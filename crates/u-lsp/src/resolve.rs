//! Scoped resolution. Names are never identities: each symbol belongs to an
//! immutable source snapshot and a declaration within that snapshot. Import
//! aliases have their own identity for editing and point to a target for calls.

use crate::{
    analysis::{SymbolKind as Kind, TokenKind},
    document::file_uri_to_path,
    index::{Import, Symbol},
    server::Server,
};
use serde_json::{Value, json};
use std::collections::HashSet;
mod inference;
pub(crate) use inference::{AliasShape, Receiver, RecordView, string_literal};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(pub String, pub usize);

/// An intrinsic is identified by its actual standard-library declaration.
/// Keep this shared by call presentation and expression inference so that
/// lexical aliases work and same-named user declarations stay independent.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Intrinsic {
    Abs,
    Assert,
    Batched,
    Convert,
    ConvertInt,
    DictGet,
    Enumerate,
    Extremum,
    Filter,
    Iter,
    Join,
    Map,
    Next,
    Print,
    Range,
    Sorted,
    Split,
    Sum,
    Zip,
}

impl Intrinsic {
    pub(crate) fn of(server: &Server, id: &Id) -> Option<Self> {
        let s = server.symbol(id);
        if id.0 == "u://stdlib/core/dict.u"
            && s.kind == Kind::Method
            && s.owner.as_deref() == Some("Dict")
            && s.name == "get"
        {
            return Some(Self::DictGet);
        }
        if id.0 == "u://stdlib/core/primitives.u"
            && s.kind == Kind::Method
            && s.owner.as_deref() == Some("str")
        {
            return match s.name.as_str() {
                "join" => Some(Self::Join),
                "split" => Some(Self::Split),
                _ => None,
            };
        }
        if id.0 != "u://stdlib/core/prelude.u" || s.kind != Kind::Function {
            return None;
        }
        match s.name.as_str() {
            "abs" => Some(Self::Abs),
            "int" => Some(Self::ConvertInt),
            "float" | "bool" | "str" => Some(Self::Convert),
            "range" => Some(Self::Range),
            "sum" => Some(Self::Sum),
            "map" => Some(Self::Map),
            "filter" => Some(Self::Filter),
            "iter" => Some(Self::Iter),
            "next" => Some(Self::Next),
            "sorted" => Some(Self::Sorted),
            "enumerate" => Some(Self::Enumerate),
            "batched" => Some(Self::Batched),
            "assert" => Some(Self::Assert),
            "max" | "min" => Some(Self::Extremum),
            "zip" => Some(Self::Zip),
            "print" => Some(Self::Print),
            _ => None,
        }
    }
}

pub struct Imported {
    pub uri: String,
    pub member: Option<String>,
}

impl Server {
    pub fn symbol(&self, id: &Id) -> &Symbol {
        &self.documents[&id.0].index().symbols[id.1]
    }

    pub fn location(&self, id: &Id) -> Value {
        let doc = &self.documents[&id.0];
        if let Some((path, line)) = doc.foreign.get(&id.1).and_then(|f| f.source.as_ref()) {
            let pos = json!({"line":line,"character":0});
            return json!({"uri":self.display_uri(path),"range":{"start":pos,"end":pos}});
        }
        json!({"uri":id.0,"range":doc.range(self.symbol(id).selection.clone())})
    }

    pub fn module_location(&self, uri: &str) -> Value {
        let doc = &self.documents[uri];
        let target = doc
            .module_source
            .as_deref()
            .map(|path| self.display_uri(path))
            .unwrap_or_else(|| uri.to_owned());
        json!({"uri":target,"range":doc.range(0..0)})
    }

    pub fn import_target(&self, uri: &str, import: &Import) -> Option<Imported> {
        let doc = self.documents.get(uri)?;
        if import.dynamic && doc.modules.contains_key("python") {
            return None;
        }
        let full = import.path.join(".");
        let member = full.rsplit_once('.');
        if !import.dynamic {
            if let Some(target) = doc.modules.get(&full) {
                return Some(Imported {
                    uri: target.clone(),
                    member: None,
                });
            }
            if let Some((prefix, tail)) = member
                && let Some(target) = doc.modules.get(prefix)
            {
                return Some(Imported {
                    uri: target.clone(),
                    member: Some(tail.to_owned()),
                });
            }
            // Closed workspace sources may not yet have a checked graph. Use
            // the same resolver for navigation, never the first matching file.
            if !self.open.contains(uri)
                && let Some(path) = file_uri_to_path(uri)
            {
                let resolve = |parts: &[String]| {
                    u_project::resolve_module(&path, parts, &self.overlays)
                        .and_then(|p| self.path_uris.get(&p))
                        .cloned()
                };
                if let Some((_, tail)) = member
                    && let Some(target) = resolve(&import.path[..import.path.len() - 1])
                    && target.ends_with(".u")
                {
                    return Some(Imported {
                        uri: target,
                        member: Some(tail.to_owned()),
                    });
                }
                if let Some(target) = resolve(&import.path) {
                    return Some(Imported {
                        uri: target,
                        member: None,
                    });
                }
            }
            if full == "python" {
                return Some(Imported {
                    uri: "u://stdlib/python/python.ui".into(),
                    member: None,
                });
            }
            if let Some(("python", name)) = member
                && let Some(bridge) = self.export("u://stdlib/python/python.ui", name)
            {
                return Some(Imported {
                    uri: bridge.0,
                    member: Some(name.to_owned()),
                });
            }
        }
        let target = self.inspections.module(uri, &full)?;
        let actual = self.documents.get(target)?.index().module_name.as_deref();
        let member = member
            .filter(|(prefix, _)| Some(*prefix) == actual)
            .map(|(_, name)| name.to_owned());
        Some(Imported {
            uri: target.to_owned(),
            member,
        })
    }

    pub fn export(&self, uri: &str, name: &str) -> Option<Id> {
        let name = if uri == "u://stdlib/python/python.ui" {
            u_syntax::contracts::canonical_name("python", name)
        } else {
            name
        };
        let index = self.documents.get(uri)?.index();
        let id = index.named(name).find(|&id| {
            let symbol = &index.symbols[id];
            (symbol.top_level() || symbol.kind == Kind::EnumMember)
                && (symbol.public || uri.starts_with("u://stdlib/"))
        })?;
        Some(Id(uri.to_owned(), id))
    }

    pub fn builtin(&self, name: &str) -> Option<Id> {
        self.core
            .get(u_syntax::contracts::canonical_name("prelude", name))
            .cloned()
            .or_else(|| self.builtin_type(name))
    }

    pub fn builtin_type(&self, name: &str) -> Option<Id> {
        self.core_types
            .get(if name == "dict" { "Dict" } else { name })
            .cloned()
    }

    pub fn binding(&self, id: &Id) -> Option<&Import> {
        self.documents
            .get(&id.0)?
            .index()
            .imports
            .iter()
            .find(|imp| imp.binding == Some(id.1))
    }

    pub fn module_of(&self, id: &Id) -> Option<String> {
        if self.symbol(id).kind != Kind::Module {
            return None;
        }
        if let Some(name) = self
            .documents
            .get(&id.0)?
            .foreign
            .get(&id.1)
            .and_then(|def| def.module.as_deref())
        {
            return self.inspections.module(&id.0, name).map(str::to_owned);
        }
        let target = self.import_target(&id.0, self.binding(id)?)?;
        target.member.is_none().then_some(target.uri)
    }

    /// Dereference selective imports for navigation and callable metadata.
    /// A cycle in a malformed project cannot recurse through the resolver.
    pub fn target(&self, mut id: Id) -> Id {
        for _ in 0..12 {
            if self.symbol(&id).kind != Kind::Module {
                break;
            }
            let Some(import) = self
                .binding(&id)
                .and_then(|imp| self.import_target(&id.0, imp))
            else {
                break;
            };
            let Some(name) = import.member else { break };
            let Some(next) = self.export(&import.uri, &name) else {
                break;
            };
            if next == id {
                break;
            }
            id = next;
        }
        id
    }

    pub fn by_name(&self, uri: &str, name: &str, offset: usize) -> Option<Id> {
        let index = self.documents.get(uri)?.index();
        if let Some(local) = index.local(name, offset) {
            let id = Id(uri.to_owned(), local);
            if self
                .binding(&id)
                .is_some_and(|import| index.symbols[local].selection == import.selection)
            {
                return Some(self.target(id));
            }
            return Some(id);
        }
        let mut exports = index
            .imports
            .iter()
            .filter(|imp| imp.binding.is_none() && imp.scope.contains(&offset))
            .filter_map(|imp| self.import_target(uri, imp))
            .filter_map(|target| self.export(&target.uri, name));
        let first = exports.next();
        if exports.next().is_some() {
            return None;
        }
        first.or_else(|| self.builtin(name))
    }

    pub fn at(&self, uri: &str, offset: usize) -> Option<Id> {
        let token = self.documents.get(uri)?.index().identifier(offset)?;
        self.resolve(uri, token)
    }

    pub fn resolve(&self, uri: &str, token: usize) -> Option<Id> {
        self.resolve_token(uri, token, false)
    }

    pub fn definition_target(&self, uri: &str, token: usize) -> Option<Id> {
        self.resolve_token(uri, token, true)
    }

    fn resolve_token(&self, uri: &str, token: usize, navigate: bool) -> Option<Id> {
        let index = self.documents.get(uri)?.index();
        let t = index.tokens.get(token)?;
        if t.kind != TokenKind::Ident {
            return None;
        }
        if let Some(&id) = index.declarations.get(&token) {
            let id = Id(uri.to_owned(), id);
            if self
                .binding(&id)
                .is_some_and(|import| import.selection == t.span)
            {
                return Some(self.target(id));
            }
            return Some(id);
        }
        if let Some(import) = index
            .import_tokens
            .get(&token)
            .and_then(|&i| index.imports.get(i))
        {
            // A path prefix denotes the module itself. In particular it is
            // never a reference to an identically spelt local 'as' binding.
            if t.span != import.selection {
                return None;
            }
            let target = self.import_target(uri, import)?;
            if let Some(member) = target.member {
                return self.export(&target.uri, &member);
            }
            return None;
        }
        if let Some(&callee) = index.named_args.get(&token) {
            let function = self.callable_at(uri, callee)?;
            // A projected Python adapter may hide a parameter of its U
            // callback. A hidden keyword is no longer a reference to it.
            if let Some((_, visible)) = self
                .call_receiver(uri, callee, &function)
                .and_then(|r| r.projected)
                && !visible.iter().any(|p| p.accepts_name() && p.name == t.text)
            {
                return None;
            }
            let function = self
                .python_method(&function, "__init__")
                .unwrap_or(function);
            let decl = self.documents.get(&function.0)?.index();
            let params = &decl.symbols[function.1].params;
            // Keys captured by **options are data, not references to the
            // options variable. Renaming that binding must leave keys alone.
            let name = params
                .iter()
                .find(|p| p.accepts_name() && p.name == t.text)
                .or_else(|| {
                    params
                        .iter()
                        .find(|p| navigate && p.kind == u_syntax::ParameterKind::VarKeyword)
                })
                .map(|p| p.name.as_str())?;
            if self.documents[&function.0]
                .foreign
                .get(&function.1)
                .is_some_and(|meta| meta.named_tuple)
            {
                return self
                    .member(&function, name)
                    .filter(|id| self.symbol(id).kind == Kind::Field);
            }
            let arg = decl.named(name).find(|&id| {
                let s = &decl.symbols[id];
                s.parent == Some(function.1) && s.kind == Kind::Parameter
            })?;
            return Some(Id(function.0, arg));
        }
        if index.is_member(token) {
            return self.receiver_member(uri, token - 1, &t.text);
        }
        if index.double_colon(token + 2)
            && index.receivers.contains_key(&(token + 3))
            && let Some(id) = self.builtin_type(&t.text)
            && u_types::reserved_class_name(&t.text)
            && t.text != "Iterator"
        {
            return Some(id);
        }
        if index.type_tokens.contains(&token)
            && index.token(token + 1) != "."
            && u_types::reserved_class_name(&t.text)
            && let Some(id) = self.builtin_type(&t.text)
        {
            return Some(id);
        }
        if matches!(t.text.as_str(), "self" | "super") {
            let owner = self.self_owner(uri, t.span.start)?;
            return if t.text == "super" {
                self.superclass(&owner)
            } else {
                Some(owner)
            };
        }
        self.by_name(uri, &t.text, t.span.start)
            .or_else(|| self.matched_variant(uri, token))
    }

    fn self_owner(&self, uri: &str, offset: usize) -> Option<Id> {
        let index = self.documents.get(uri)?.index();
        // A nested closure can still refer to the outer method's receiver.
        let method = index
            .symbols
            .iter()
            .filter(|s| s.range.contains(&offset) && s.owner.is_some())
            .min_by_key(|s| s.range.len())?;
        self.by_name(uri, method.owner.as_ref()?, method.selection.start)
    }

    fn superclass(&self, id: &Id) -> Option<Id> {
        self.parents(id)
            .into_iter()
            .find(|parent| self.symbol(parent).kind == Kind::Class)
    }

    pub fn parents(&self, id: &Id) -> Vec<Id> {
        let owner = self.symbol(id);
        let mut result = self.python_base(id).into_iter().collect::<Vec<_>>();
        for edge in &self.documents[&id.0].index().edges {
            if edge.target == owner.name
                && self.by_name(&id.0, &edge.target, edge.range.start).as_ref() == Some(id)
                && let Some(base) = self.by_name(&id.0, &edge.interface, edge.range.start)
            {
                let base = self.target(base);
                if base != *id && !result.contains(&base) {
                    result.push(base);
                }
            }
        }
        result
    }

    pub fn children(&self, id: &Id) -> Vec<Id> {
        let mut result = Vec::new();
        for (uri, doc) in &self.documents {
            if uri.starts_with("python://") {
                continue;
            }
            for &i in doc.index().flow.python_classes.keys() {
                let child = Id(uri.clone(), i);
                if self.python_base(&child).as_ref() == Some(id) {
                    result.push(child);
                }
            }
            for edge in &doc.index().edges {
                if let Some(base) = self.by_name(uri, &edge.interface, edge.range.start)
                    && self.target(base) == *id
                    && let Some(child) = self.by_name(uri, &edge.target, edge.range.start)
                {
                    let child = self.target(child);
                    if child != *id && !result.contains(&child) {
                        result.push(child);
                    }
                }
            }
        }
        result
    }

    fn ancestors(&self, root: &Id) -> Vec<Id> {
        let mut owners = vec![root.clone()];
        let mut seen = HashSet::from([root.clone()]);
        let mut i = 0;
        while i < owners.len() && owners.len() < 64 {
            for base in self.parents(&owners[i]) {
                if seen.insert(base.clone()) {
                    owners.push(base);
                }
            }
            i += 1;
        }
        owners
    }

    pub fn members(&self, id: &Id) -> Vec<Id> {
        if let Some(uri) = self.module_of(id) {
            let Some(doc) = self.documents.get(&uri) else {
                return vec![];
            };
            return doc
                .index()
                .symbols
                .iter()
                .enumerate()
                .filter(|(_, s)| s.public && (s.top_level() || s.kind == Kind::EnumMember))
                .map(|(id, _)| Id(uri.clone(), id))
                .collect();
        }
        let mut result = Vec::new();
        for owner in self.ancestors(id) {
            let name = &self.symbol(&owner).name;
            for (n, s) in self.documents[&owner.0].index().symbols.iter().enumerate() {
                if (s.name != "fn" || owner.0.starts_with("python://"))
                    && s.owner.as_ref() == Some(name)
                    && (s.parent.is_none() || s.parent == Some(owner.1))
                    || s.kind == Kind::EnumMember && s.parent == Some(owner.1)
                {
                    result.push(Id(owner.0.clone(), n));
                }
            }
        }
        result
    }

    pub fn member(&self, id: &Id, name: &str) -> Option<Id> {
        if let Some(method) = self.python_method(id, name) {
            return Some(method);
        }
        if let Some(uri) = self.module_of(id) {
            return self.export(&uri, name);
        }
        let owners = self.ancestors(id);
        let name = if id.0.starts_with("u://stdlib/core/") {
            u_syntax::contracts::canonical_name(&self.symbol(id).name, name)
        } else {
            name
        };
        // The implementation and the caller can independently use either
        // spelling. Only a real bundled protocol permits the alternate.
        let alternate = owners
            .iter()
            .filter(|owner| owner.0 == "u://stdlib/core/interfaces.u")
            .find_map(|owner| {
                let protocol = &self.symbol(owner).name;
                let canonical = u_syntax::contracts::canonical_name(protocol, name);
                (canonical != name).then_some(canonical).or_else(|| {
                    u_syntax::contracts::legacy_operator(name)
                        .filter(|old| u_syntax::contracts::canonical_name(protocol, old) == name)
                })
            });
        for owner in owners {
            let target = &self.symbol(&owner).name;
            let index = self.documents[&owner.0].index();
            if let Some(child) = index
                .named(name)
                .chain(alternate.into_iter().flat_map(|n| index.named(n)))
                .find(|&n| {
                    let s = &index.symbols[n];
                    s.owner.as_ref() == Some(target)
                        && (s.parent.is_none() || s.parent == Some(owner.1))
                        || s.kind == Kind::EnumMember && s.parent == Some(owner.1)
                })
            {
                return Some(Id(owner.0.clone(), child));
            }
        }
        if name == "__init__"
            && self.documents[&id.0].index().is_interface
            && self.symbol(id).kind == Kind::Class
        {
            return self.member(id, "init");
        }
        None
    }

    pub fn data(&self, id: &Id) -> Value {
        // This opaque field occurs in every completion item. An index is
        // meaningful only in the unique immutable snapshot that supplied it.
        json!([id.0, self.documents[&id.0].snapshot, id.1])
    }

    /// A client may resolve a completion or lens after another edit. Never use
    /// a stale symbol index against a newer snapshot.
    pub fn symbol_from_data(&self, data: &Value) -> Option<Id> {
        if let Some(fields) = data.as_array() {
            let [uri, snapshot, symbol] = fields.as_slice() else {
                return None;
            };
            let uri = uri.as_str()?;
            let doc = self.documents.get(uri)?;
            let index = usize::try_from(symbol.as_u64()?).ok()?;
            return (snapshot.as_u64()? == doc.snapshot && index < doc.index().symbols.len())
                .then(|| Id(uri.to_owned(), index));
        }
        // Older clients may return the expanded location or a bare name.
        let name = data["name"].as_str()?;
        if let Some(uri) = data["uri"].as_str() {
            let doc = self.documents.get(uri)?;
            if data["snapshot"]
                .as_u64()
                .is_some_and(|stamp| stamp != doc.snapshot)
            {
                return None;
            }
            if let Some(version) = data["version"].as_i64()
                && Some(version) != doc.version
            {
                return None;
            }
            let offset = data["offset"].as_u64().map(|v| v as usize);
            let id = doc.index().named(name).find(|&id| {
                offset.is_none_or(|offset| doc.index().symbols[id].selection.start == offset)
            })?;
            return Some(Id(uri.to_owned(), id));
        }
        // Compatibility with older clients that sent only the name. Return
        // metadata only when the open buffers identify a unique declaration.
        let mut ids = self.open.iter().flat_map(|uri| {
            self.documents[uri]
                .index()
                .named(name)
                .map(|id| Id(uri.to_owned(), id))
        });
        let id = ids.next()?;
        ids.next().is_none().then_some(id)
    }
}
