//! Navigation, references, reference lenses and safe workspace renames.

use crate::{
    analysis::{SymbolKind as Kind, TokenKind, is_identifier},
    document::{Document, canonical, file_uri_to_path},
    resolve::Id,
    server::{Server, is_virtual},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs};

mod doc_links;
pub(crate) use doc_links::DocTarget;

impl Server {
    fn declaration(&self, id: &Id) -> Option<Id> {
        let source = file_uri_to_path(&id.0)?;
        let interface = self
            .path_uris
            .get(&canonical(&source.with_extension("ui")))?;
        let symbol = self.symbol(id);
        if let Some(owner) = &symbol.owner {
            self.member(&self.export(interface, owner)?, &symbol.name)
        } else if symbol.top_level() {
            self.export(interface, &symbol.name)
        } else {
            None
        }
    }

    fn implementations(&self, id: &Id) -> Vec<Id> {
        let symbol = self.symbol(id);
        if symbol.kind == Kind::Method
            && let Some(parent) = symbol.parent
        {
            let owner = Id(id.0.clone(), parent);
            if self.symbol(&owner).kind == Kind::Interface {
                return self
                    .children(&owner)
                    .iter()
                    .filter_map(|child| self.member(child, &symbol.name))
                    .filter(|member| member != id)
                    .collect();
            }
        }
        if self.documents[&id.0].index().is_interface
            && let Some(path) = file_uri_to_path(&id.0)
            && let Some(uri) = self.path_uris.get(&canonical(&path.with_extension("u")))
        {
            let target = if let Some(owner) = &symbol.owner {
                self.export(uri, owner)
                    .and_then(|owner| self.member(&owner, &symbol.name))
            } else {
                self.export(uri, &symbol.name)
            };
            return target.into_iter().collect();
        }
        if symbol.kind.is_function() {
            return Vec::new();
        }
        self.type_of(id)
            .map_or_else(Vec::new, |ty| self.children(&ty))
    }

    pub fn navigate(&self, uri: &str, offset: usize, method: &str) -> Value {
        if matches!(
            method,
            "textDocument/definition" | "textDocument/declaration"
        ) && let Some((_, target)) = self.doc_link_at(uri, offset)
        {
            let location = match target {
                DocTarget::Module(uri, span) => {
                    json!({"uri":uri,"range":self.documents[uri].range(span)})
                }
                DocTarget::Symbol(id) => {
                    let id = if method == "textDocument/declaration" {
                        self.declaration(&id).unwrap_or(id)
                    } else {
                        id
                    };
                    self.location(&id)
                }
            };
            return Value::Array(vec![location]);
        }
        if let Some(target) = self.navigate_record_key(uri, offset, method) {
            return target;
        }
        let index = self.documents[uri].index();
        let operator = self.operator_target(uri, offset);
        let Some(token) = operator
            .as_ref()
            .map(|(i, _)| *i)
            .or_else(|| index.identifier(offset))
        else {
            return Value::Null;
        };
        if let Some(import) = index
            .import_tokens
            .get(&token)
            .and_then(|&i| index.imports.get(i))
            && let Some(target) = self.import_target(uri, import)
            && (import.selection != index.tokens[token].span || target.member.is_none())
            && self.documents.contains_key(&target.uri)
        {
            return Value::Array(vec![self.module_location(&target.uri)]);
        }
        let Some(id) = operator
            .map(|(_, id)| id)
            .or_else(|| self.definition_target(uri, token))
        else {
            return Value::Null;
        };
        let target = self.target(id.clone());
        let items = match method {
            "textDocument/implementation" => self.implementations(&target),
            "textDocument/typeDefinition" => self
                .type_at(uri, token)
                .or_else(|| {
                    // A dynamic write with unknown type has no reliable
                    // destination. The original initializer is now stale.
                    if target.0 == uri
                        && self.documents[uri]
                            .write(target.1, index.tokens[token].span.start)
                            .is_some()
                    {
                        return None;
                    }
                    self.type_of(&target)
                })
                .into_iter()
                .collect(),
            "textDocument/declaration" if id != target => vec![id],
            "textDocument/declaration" => vec![self.declaration(&target).unwrap_or(target)],
            _ => {
                if let Some(module) = self.module_of(&target)
                    && self.documents.contains_key(&module)
                {
                    return Value::Array(vec![self.module_location(&module)]);
                }
                vec![target]
            }
        };
        Value::Array(items.iter().map(|item| self.location(item)).collect())
    }

    /// Restrict scans for non-public lexical symbols to their declaring file.
    /// Public member names are still resolved at each receiver, never matched
    /// solely by spelling. Return token IDs rather than recomputing ranges.
    fn occurrences(&self, id: &Id, declaration: bool, only: Option<&str>) -> Vec<(String, usize)> {
        let symbol = self.symbol(id);
        let external = symbol.public
            || symbol.owner.is_some()
            || is_virtual(&id.0)
            || symbol.kind == Kind::Parameter
                && symbol.parent.is_some_and(|parent| {
                    let f = &self.documents[&id.0].index().symbols[parent];
                    f.public || f.owner.is_some()
                });
        let mut result = Vec::new();
        for (uri, doc) in &self.documents {
            if self.cancelled() {
                return vec![];
            }
            if only.is_some_and(|requested| uri != requested)
                || uri != &id.0 && (!external || is_virtual(uri))
            {
                continue;
            }
            if !doc.text.contains(&symbol.name) {
                continue;
            }
            for (i, t) in doc.index().tokens.iter().enumerate() {
                if t.kind != TokenKind::Ident || t.text != symbol.name {
                    continue;
                }
                let is_decl = uri == &id.0 && t.span == symbol.selection;
                if is_decl && declaration || !is_decl && self.resolve(uri, i).as_ref() == Some(id) {
                    result.push((uri.clone(), i));
                }
            }
        }
        result
    }

    fn locations(&self, id: &Id, declaration: bool) -> Vec<Value> {
        self.occurrences(id, declaration, None)
            .into_iter()
            .map(|(uri, i)| {
                let doc = &self.documents[&uri];
                json!({"uri":uri,"range":doc.range(doc.index().tokens[i].span.clone())})
            })
            .collect()
    }

    pub fn references(&self, uri: &str, offset: usize, declaration: bool) -> Value {
        self.at(uri, offset).map_or(Value::Null, |id| {
            Value::Array(self.locations(&id, declaration))
        })
    }

    pub fn highlights(&self, uri: &str, offset: usize) -> Value {
        let Some(id) = self.at(uri, offset) else {
            return json!([]);
        };
        let doc = &self.documents[uri];
        let index = doc.index();
        Value::Array(self.occurrences(&id,true,Some(uri)).into_iter().map(|(_,i)|{
            let write=index.writes.contains(&i) || index.declarations.contains_key(&i);
            json!({"range":doc.range(index.tokens[i].span.clone()),"kind":if write{3}else{2}})
        }).collect())
    }

    pub fn code_lenses(&self, uri: &str, doc: &Document) -> Value {
        Value::Array(doc.index().symbols.iter().enumerate()
            .filter(|(_,s)|s.kind.is_function() || s.kind.is_type() && s.kind!=Kind::TypeParameter)
            .map(|(i,s)|json!({"range":doc.range(s.selection.clone()),"data":self.data(&Id(uri.to_owned(),i))})).collect())
    }

    pub fn resolve_lens(&self, lens: &Value) -> Value {
        let mut result = lens.clone();
        if let Some(id) = self.symbol_from_data(&lens["data"]) {
            let refs = self.locations(&id, false);
            let title = format!(
                "{} reference{}",
                refs.len(),
                if refs.len() == 1 { "" } else { "s" }
            );
            let pos = self.documents[&id.0].position(self.symbol(&id).selection.start);
            result["command"] =
                json!({"title":title,"command":"u.showReferences","arguments":[id.0,pos,refs]});
        }
        result
    }

    pub fn writable(&self, uri: &str) -> bool {
        let Some(path) = file_uri_to_path(uri) else {
            return false;
        };
        let path = canonical(&path);
        if crate::workspace::installed(&path) {
            return false;
        }
        if !self.open.contains(uri) && !self.roots.iter().any(|root| path.starts_with(root)) {
            return false;
        }
        if let Ok(meta) = fs::metadata(&path) {
            if !meta.is_file() || meta.permissions().readonly() {
                return false;
            }
            if !self.open.contains(uri)
                && fs::read_to_string(path).as_ref().ok()
                    != self.documents.get(uri).map(|doc| &doc.text)
            {
                return false;
            }
        } else if !self.open.contains(uri) {
            return false;
        }
        true
    }

    fn editable_identity(&self, id: &Id) -> bool {
        let s = self.symbol(id);
        let index = self.documents[&id.0].index();
        // Python code can also access a U-initialized field by its string name.
        if index.flow.python_fields.contains_key(&id.1)
            || !is_identifier(&s.name)
            || !self.writable(&id.0)
            || index.is_interface
            || !index.complete
        {
            return false;
        }
        if s.kind == Kind::Module
            && self
                .binding(id)
                .is_none_or(|imp| imp.is_mod || imp.selection == s.selection)
        {
            return false;
        }
        // Interface conformance and native links cannot be renamed by editing
        // one side of the contract. Refuse these until all sides are editable.
        if s.kind == Kind::Method
            && (s.name == "init"
                || s.parent.is_none()
                || s.parent
                    .is_some_and(|p| index.symbols[p].kind == Kind::Interface)
                || index.edges.iter().any(|e| {
                    Some(&e.target) == s.owner.as_ref() || Some(&e.interface) == s.owner.as_ref()
                }))
        {
            return false;
        }
        if (s.public || s.owner.is_some()) && self.declaration(id).is_some() {
            return false;
        }
        if s.kind == Kind::Parameter
            && let Some(parent) = s.parent
            && self.declaration(&Id(id.0.clone(), parent)).is_some()
        {
            return false;
        }
        // A method table contains immutable string keys. A U function
        // rename cannot safely rewrite the dynamically bound Python member.
        if s.kind == Kind::Function
            && index
                .flow
                .python_classes
                .keys()
                .any(|&class| self.binds_receiver(&Id(id.0.clone(), class), id))
        {
            return false;
        }
        if index.linked.contains(&id.1) || s.parent.is_some_and(|p| index.linked.contains(&p)) {
            return false;
        }
        if s.owner.is_some() && self.ambiguous_member_access(id) {
            return false;
        }
        !index.named(&s.name).any(|i| {
            let other = &index.symbols[i];
            i != id.1
                && s.owner == other.owner
                && s.parent == other.parent
                && s.scope.end == other.scope.end
        })
    }

    fn ambiguous_member_access(&self, id: &Id) -> bool {
        let target = self.symbol(id);
        self.documents.iter().any(|(uri, doc)| {
            if is_virtual(uri) || !doc.text.contains(&target.name) {
                return false;
            }
            let index = doc.index();
            if uri != &id.0
                && !index.imports.iter().any(|import| {
                    self.import_target(uri, import)
                        .is_some_and(|m| m.uri == id.0)
                })
            {
                return false;
            }
            index.tokens.iter().enumerate().any(|(i, t)| {
                t.text == target.name
                    && index.is_member(i)
                    && !index.import_tokens.contains_key(&i)
                    && self.receiver(uri, i - 1).is_none()
            })
        })
    }

    fn conflicts(&self, id: &Id, name: &str, edits: &[(String, usize)]) -> bool {
        let symbol = self.symbol(id);
        if self.builtin(name).is_some() {
            return true;
        }
        if let Some(owner) = &symbol.owner {
            if symbol.kind == Kind::Method && name == "init" {
                return true;
            }
            let index = self.documents[&id.0].index();
            if index
                .named(name)
                .any(|i| index.symbols[i].owner.as_ref() == Some(owner))
            {
                return true;
            }
        }
        for (uri, i) in edits {
            let index = self.documents[uri].index();
            let token = &index.tokens[*i];
            if index.is_member(*i) && !index.import_tokens.contains_key(i) {
                continue;
            }
            if index.named_args.contains_key(i) {
                continue;
            }
            if self.by_name(uri, name, token.span.start).is_some() {
                return true;
            }
        }
        let index = self.documents[&id.0].index();
        // Also guard against introducing a binding that captures an existing
        // use, even if the old identifier never appeared at that location.
        index.tokens.iter().enumerate().any(|(i, t)| {
            if t.kind != TokenKind::Ident
                || t.text != name
                || symbol.scope_at(t.span.start).is_none()
            {
                return false;
            }
            if index.is_member(i) || index.named_args.contains_key(&i) {
                return false;
            }
            if let Some(&other) = index.declarations.get(&i) {
                let other = &index.symbols[other];
                return other.owner == symbol.owner
                    && other.parent == symbol.parent
                    && other.scope.end == symbol.scope.end;
            }
            if symbol.owner.is_some() {
                return false;
            }
            index.local(name, t.span.start).is_none_or(|owner| {
                let binding = &index.symbols[owner];
                binding.scope.start <= symbol.scope.start || binding.scope.end >= symbol.scope.end
            })
        })
    }

    pub fn rename(&self, uri: &str, offset: usize, new: Option<&str>) -> Value {
        let doc = &self.documents[uri];
        let Some(i) = doc.index().identifier(offset) else {
            return Value::Null;
        };
        let token = &doc.index().tokens[i];
        let Some(id) = self.resolve(uri, i) else {
            return Value::Null;
        };
        if !self.editable_identity(&id) || token.text != self.symbol(&id).name {
            return Value::Null;
        }
        let occurrences = self.occurrences(&id, true, None);
        if occurrences.is_empty()
            || occurrences
                .iter()
                .any(|(target, _)| !self.documents[target].index().complete)
        {
            return Value::Null;
        }
        let mut grouped = BTreeMap::<String, Vec<usize>>::new();
        for (file, token) in &occurrences {
            grouped.entry(file.clone()).or_default().push(*token);
        }
        if grouped.keys().any(|file| !self.writable(file)) {
            return Value::Null;
        }
        let Some(name) = new else {
            return json!({"range":doc.range(token.span.clone()),"placeholder":token.text});
        };
        if !is_identifier(name) || name == token.text || self.conflicts(&id, name, &occurrences) {
            return Value::Null;
        }
        let mut changes = BTreeMap::new();
        for (file, ids) in grouped {
            let doc = &self.documents[&file];
            let mut after = doc.text.clone();
            let mut edits = Vec::new();
            for &token in ids.iter().rev() {
                let span = doc.index().tokens[token].span.clone();
                after.replace_range(span.clone(), name);
                edits.push(json!({"range":doc.range(span),"newText":name}));
            }
            let Ok(program) = u_syntax::parse(&file, &after) else {
                return Value::Null;
            };
            // Changing an identifier can turn a call into a suspension or a
            // yielded value into delegation, even when the result parses.
            if matches!(name, "yield" | "from") {
                let revised = crate::index::Index::new(&after, Some(&program));
                if ids.iter().any(|&i| {
                    revised
                        .tokens
                        .get(i)
                        .is_none_or(|t| t.kind != TokenKind::Ident || t.text != name)
                }) {
                    return Value::Null;
                }
            }
            edits.reverse();
            changes.insert(file, edits);
        }
        if self.versioned_edits {
            let docs=changes.into_iter().map(|(uri,edits)|json!({"textDocument":{"uri":uri,"version":self.documents[&uri].version},"edits":edits})).collect::<Vec<_>>();
            json!({"documentChanges":docs})
        } else {
            json!({"changes":changes})
        }
    }
}
