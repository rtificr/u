//! Language features built from the same indexed declarations as navigation.

use crate::{
    analysis::{self, SymbolKind as Kind, TokenKind},
    document::{Document, file_uri_to_path, path_to_uri},
    index::{Parameter, Symbol},
    navigation::DocTarget,
    resolve::{AliasShape, Id, Intrinsic},
    server::Server,
};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};
use u_syntax::{ParameterKind, Span};
use u_types::Type;

// These immutable documents come from the compiler's bundled U sources.
// Workspace files and inspected libraries can contain arbitrary Markdown.
fn bundled_docs(uri: &str) -> bool {
    uri.starts_with("u://stdlib/core/") || uri == "u://stdlib/python/python.ui"
}

fn markup(docs: &str, signature: &str, uri: &str) -> Value {
    let language = if uri.starts_with("python://") {
        "python"
    } else {
        "u"
    };
    // Code fences prevent text from third-party docstrings from becoming
    // clickable commands, images, or arbitrary Markdown.
    let clean = |text: &str| text.replace("```", "``\u{200b}`");
    let mut result = format!("```{language}\n{}\n```", clean(signature));
    if !docs.is_empty() {
        result.push_str("\n\n");
        if bundled_docs(uri) {
            result.push_str(docs);
        } else {
            result.push_str(&format!("```text\n{}\n```", clean(docs)));
        }
    }
    json!({"kind":"markdown","value":result})
}

fn region(doc: &Document, p: &Value) -> Option<Span> {
    if let Some(value) = p.get("range") {
        doc.checked_range(value)
    } else {
        Some(0..doc.text.len())
    }
}

mod calls;
mod records;

impl Server {
    fn symbol_markup(&self, id: &Id, signature: &str) -> Value {
        let symbol = self.symbol(id);
        // A local comment on a use binding takes precedence. The module URI
        // controls Markdown trust only for docs read from that module itself.
        if symbol.documentation.is_empty()
            && let Some(uri) = self.module_of(id)
            && let Some(module) = self.documents.get(&uri)
            && let Some(docs) = u_syntax::module_documentation(&module.text)
        {
            return markup(&docs.text, signature, &uri);
        }
        markup(&symbol.documentation, signature, &id.0)
    }

    /// Flow information is position sensitive. For an imported declaration
    /// an offset in another file has no meaning, so start at its own binding.
    fn binding_label(&self, id: &Id, uri: &str, offset: usize) -> Option<String> {
        let s = self.symbol(id);
        if !matches!(
            s.kind,
            Kind::Field | Kind::Constant | Kind::Variable | Kind::Parameter
        ) || s.ty.is_some() && s.ty.as_deref() != Some("any")
            || self.python_class(id).is_some()
            || self.documents[&id.0]
                .index()
                .flow
                .returns
                .contains_key(&id.1)
        {
            return None;
        }
        // Primitive annotations need no receiver lookup. Use the compiler
        // answer directly for unchanged bindings, including large scopes.
        let doc = &self.documents[&id.0];
        if let Some(init) = &s.initializer
            && !doc.index().flow.writes.contains_key(&id.1)
            && let Some(ty @ (Type::Int | Type::Float | Type::Str | Type::Bool)) =
                doc.types.get(&(init.start, init.end))
        {
            return Some(ty.to_string());
        }
        let position = if uri == id.0 {
            offset
        } else {
            s.selection.start
        };
        self.type_label_at(id, position)
            .filter(|ty| !matches!(ty.as_str(), "any" | "never" | ""))
            .or_else(|| {
                // An unknown reassigned value must not recover a stale
                // initializer type from an earlier flow state.
                if doc.write(id.1, position).is_some() {
                    return None;
                }
                let init = s.initializer.as_ref()?;
                self.documents[&id.0]
                    .types
                    .get(&(init.start, init.end))
                    .filter(|ty| !matches!(ty, Type::Module(_) | Type::Any | Type::Never))
                    .map(ToString::to_string)
            })
    }

    fn detail(&self, uri: &str, offset: usize, id: &Id, mut label: String) -> String {
        if let Some(ty) = self.binding_label(id, uri, offset) {
            if let Some(prefix) = label.strip_suffix(": any") {
                label = prefix.to_owned();
            }
            label.push_str(": ");
            label.push_str(&ty);
        }
        label
    }

    pub fn hover(&self, uri: &str, offset: usize) -> Value {
        if let Some(hover) = self.record_hover(uri, offset) {
            return hover;
        }
        let doc = &self.documents[uri];
        let index = doc.index();
        if let Some((span, target)) = self.doc_link_at(uri, offset) {
            let contents = match target {
                DocTarget::Symbol(id) => self.symbol_markup(&id, &self.symbol(&id).signature),
                DocTarget::Module(uri, selection) => {
                    let source = &self.documents[uri].text;
                    let docs = u_syntax::module_documentation(source).unwrap_or_default();
                    markup(&docs.text, &format!("module {}", &source[selection]), uri)
                }
            };
            return json!({"contents":contents,"range":doc.range(span)});
        }
        if let Some((token, id)) = self.operator_target(uri, offset) {
            let s = self.symbol(&id);
            let last = token + usize::from(index.shifts.contains(&token));
            return json!({"contents":self.symbol_markup(&id,&s.signature),
                "range":doc.range(index.tokens[token].span.start..index.tokens[last].span.end)});
        }
        let Some(token) = index.identifier(offset) else {
            // A closing delimiter identifies the result of a whole call or
            // subscript, even when the method itself has no source location.
            let i = index.first(offset);
            if matches!(index.token(i), ")" | "]")
                && let Some(ty) = self.expression_type_label(uri, i)
            {
                return json!({"contents":{"kind":"plaintext","value":ty},
                    "range":doc.range(index.tokens[i].span.clone())});
            }
            return Value::Null;
        };
        let span = index.tokens[token].span.clone();
        if let Some(id) = self.resolve(uri, token) {
            let id = self.target(id);
            let id = if index.is_member(token)
                && index.flow.calls.contains_key(&token)
                && matches!(self.symbol(&id).kind, Kind::Variable | Kind::Constant)
                && let Some(declaration) = self.chain_declaration(id.clone())
            {
                declaration
            } else {
                id
            };
            let s = self.symbol(&id);
            // Navigation still points to the original U parameter. A
            // projected adapter exposes it as required, without its default.
            if s.kind == Kind::Parameter
                && let Some(&callee) = index.named_args.get(&token)
                && let Some(function) = self.callable_at(uri, callee)
                && let Some(recv) = self.call_receiver(uri, callee, &function)
                && recv.projected.is_some()
                && let Some(param) = self
                    .form(Some(&recv), &function, None)
                    .params
                    .iter()
                    .find(|p| p.accepts_name() && p.name == s.name)
            {
                return json!({"contents":self.symbol_markup(&id,&param.label),"range":doc.range(span)});
            }
            let recv = self.member_context_at(uri, token);
            let count = self.variants(&id, recv.as_ref());
            let variant = self
                .preferred(uri, token, &id)
                .map(|i| i.min(count.saturating_sub(1)));
            let form = self.form(recv.as_ref(), &id, variant);
            let mut signature = self.detail(uri, span.start, &id, form.label);
            if count > 1 {
                for n in (0..count).filter(|&i| Some(i) != variant).take(5) {
                    signature.push('\n');
                    signature.push_str(&self.form(recv.as_ref(), &id, Some(n)).label);
                }
                if count > 6 {
                    signature.push_str(&format!("\n… {} more overloads", count - 6));
                }
            }
            if let Some(meta) = self.documents[&id.0].foreign.get(&id.1) {
                if let Some(ref ty) = meta.instance_type {
                    signature.push_str(&format!("\n# Callable instance of {ty}"));
                }
                if meta.return_hint_only {
                    signature.push_str("\n# Estimated return type");
                }
            }
            return json!({"contents":self.symbol_markup(&id,&signature),"range":doc.range(span)});
        }
        if let Some(&callee) = index.named_args.get(&token)
            && let Some(form) = self.call_form(uri, callee)
            && let Some((n, p)) = form
                .params
                .iter()
                .enumerate()
                .find(|(_, p)| {
                    p.accepts_name() && p.name == self.keyword_name(uri, callee, index.token(token))
                })
                .or_else(|| {
                    form.params
                        .iter()
                        .enumerate()
                        .find(|(_, p)| p.kind == ParameterKind::VarKeyword)
                })
        {
            let mut value = p.label.clone();
            if let Some(doc) = form.doc(n) {
                value.push_str("\n\n");
                value.push_str(doc);
            }
            return json!({"contents":{"kind":"plaintext","value":value},"range":doc.range(span)});
        }
        if let Some(ty) = doc.types.get(&(span.start, span.end)) {
            return json!({"contents":{"kind":"plaintext","value":ty.to_string()},"range":doc.range(span)});
        }
        Value::Null
    }

    /// An unfinished import has no edge yet. Offer direct library aliases
    /// from this package, never the contents of the whole install store.
    fn library_items(
        &self,
        uri: &str,
        module: &str,
        prefix: &str,
        items: &mut BTreeMap<String, Value>,
    ) {
        let Some(source) = file_uri_to_path(uri) else {
            return;
        };
        // `use name.` may not parse until the next identifier arrives. Use
        // exactly the compiler's lookup order, including shadowing and
        // ambiguity checks. Never launch an inspector for partial input.
        if !module.is_empty() {
            if !analysis::is_identifier(module) {
                return;
            }
            let Some(target) =
                u_project::resolve_module(&source, &[module.to_owned()], &self.overlays)
            else {
                return;
            };
            let disk;
            let library = if let Some(doc) = self
                .path_uris
                .get(&target)
                .and_then(|uri| self.documents.get(uri))
            {
                doc
            } else {
                // Limit speculative reads. Normal, complete imports use
                // the checked graph and have no completion-specific cap.
                if !target
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() <= 512 * 1024)
                {
                    return;
                }
                let Ok(text) = std::fs::read_to_string(target) else {
                    return;
                };
                disk = Document::new(text, None);
                &disk
            };
            for s in &library.index().symbols {
                if s.top_level() && s.public && s.name.starts_with(prefix) {
                    items.insert(
                        s.name.clone(),
                        json!({
                            "label":s.name, "kind":s.kind.completion_kind(), "detail":s.signature
                        }),
                    );
                }
            }
            return;
        }
        let Ok(Some(project)) = u_project::project_from(&source) else {
            return;
        };
        let own = (project.name, project.root.join("src"));
        for (alias, directory) in project.dependencies.into_iter().chain([own]) {
            let name = alias.replace('-', "_");
            if !name.starts_with(prefix) || !analysis::is_identifier(&name) {
                continue;
            }
            let entry = ["lib", &name].iter().any(|stem| {
                ["u", "ui"].iter().any(|ext| {
                    let path = directory.join(stem).with_extension(ext);
                    path != source && (self.overlays.contains_key(&path) || path.is_file())
                })
            });
            if entry {
                items.entry(name.clone()).or_insert_with(|| {
                    json!({
                        "label":name, "kind":9, "detail":format!("U package {alias}")
                    })
                });
            }
        }
    }

    /// Imported modules can also be suggested at an unfinished use path.
    /// Only consult this document's resolved graph and inspected environment.
    fn import_items(&self, uri: &str, path: &str, prefix: &str) -> BTreeMap<String, Value> {
        let mut items = BTreeMap::new();
        let stem = path.strip_suffix('.').unwrap_or(path);
        let doc = &self.documents[uri];
        if doc.graph_checked && (path.is_empty() || !doc.modules.contains_key(stem)) {
            self.library_items(uri, stem, prefix, &mut items);
        }
        let modules = doc
            .modules
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .chain(self.inspections.known_modules(uri))
            .chain([("python", "u://stdlib/python/python.ui")]);
        for (module, target) in modules {
            if let Some(name) = module.strip_prefix(path).and_then(|s| s.split('.').next())
                && !name.is_empty()
                && name.starts_with(prefix)
            {
                items.entry(name.into()).or_insert_with(
                    || json!({"label":name,"kind":9,"detail":format!("module {path}{name}")}),
                );
            }
            if module == stem
                && let Some(d) = self.documents.get(target)
            {
                for (i, s) in d.index().symbols.iter().enumerate() {
                    if s.top_level() && s.public && s.name.starts_with(prefix) {
                        items.entry(s.name.clone()).or_insert_with(|| json!({"label":s.name,
                            "kind":s.kind.completion_kind(),"detail":s.signature,"data":self.data(&Id(target.to_owned(),i))}));
                    }
                }
            }
        }
        items
    }

    pub fn completion(&self, uri: &str, offset: usize) -> Value {
        let doc = &self.documents[uri];
        let index = doc.index();
        let (mut start, mut end) = (offset, offset);
        if let Some(i) = index.before(offset) {
            let t = &index.tokens[i];
            if t.span.end >= offset {
                match t.kind {
                    TokenKind::String => {
                        return self
                            .record_completions(uri, i, offset)
                            .unwrap_or_else(|| json!({"isIncomplete":false,"items":[]}));
                    }
                    TokenKind::Comment
                    | TokenKind::FStringStart
                    | TokenKind::FStringEnd
                    | TokenKind::Field('}') => {
                        return json!({"isIncomplete":false,"items":[]});
                    }
                    TokenKind::Ident | TokenKind::Keyword => {
                        start = t.span.start;
                        end = t.span.end;
                    }
                    _ => {}
                }
            }
        }
        let prefix = &doc.text[start..offset];
        let line = &doc.text[doc.line_range(doc.line(start)).start..start];
        let line = line
            .trim_start()
            .strip_prefix("pub ")
            .unwrap_or(line.trim_start());
        let list = |items: BTreeMap<String, Value>| {
            let mut result = json!({"isIncomplete":self.inspections.busy(uri)});
            result["items"] = Value::Array(items.into_values().collect());
            result
        };
        if let Some(path) = line.strip_prefix("use ").map(str::trim_start)
            && !path.contains(char::is_whitespace)
        {
            return list(self.import_items(uri, path, prefix));
        }
        let dot = index.before(start).filter(|&i| {
            (index.double_colon(i)
                || index.token(i) == "." && !(i > 0 && index.token(i - 1) == "."))
                && doc.text[index.tokens[i].span.end..start]
                    .trim_matches([' ', '\t'])
                    .is_empty()
        });
        // At the start of an existing word the preceding token is the dot.
        // Look through the whole word before deciding whether to insert ().
        if end == start
            && let Some(token) = index.tokens.get(index.first(start))
            && token.span.start == start
            && token.kind == TokenKind::Ident
        {
            end = token.span.end;
        }
        let tail = doc.text[end..].trim_start_matches([' ', '\t']);
        let qualified = dot.is_some_and(|i| index.double_colon(i));
        let type_context = !qualified && index.annotation_at(&doc.text, start);
        let snippets = self.call_snippets
            && self.snippet_support
            && !tail.starts_with(['(', '.'])
            && !line.starts_with("use ")
            && !index.exception_selector(start)
            && !type_context
            && !index.before(start).is_some_and(|i| {
                matches!(
                    index.token(i),
                    "fn" | "class" | "mod" | "interface" | "impl" | "as" | "let" | "const" | "->"
                ) || (i > 0
                    && index.token(i) == "*"
                    && index.token(i - 1) == "fn"
                    && (i < 2 || index.token(i - 2) != "."))
            });
        let mut items = BTreeMap::new();
        let recv = dot.and_then(|i| self.member_context(uri, i));
        let pattern = recv
            .as_ref()
            .is_some_and(|r| self.symbol(&r.symbol).kind == Kind::Enum)
            && dot.is_some_and(|i| index.variant_position(&doc.text, i));
        let mut insert = |id: Id, alias: Option<&str>| {
            let s = self.symbol(&id);
            let name = if let Some(alias) = alias {
                alias
            } else if dot.is_some() && self.interface_init(&id) {
                "__init__"
            } else {
                &s.name
            };
            if !name.starts_with(prefix)
                || items.contains_key(name)
                || name.starts_with("__") && name != "__init__" && !prefix.starts_with('_')
            {
                return;
            }
            let target = self.target(id.clone());
            let symbol = self.symbol(&target);
            let variant = if Intrinsic::of(self, &target) == Some(Intrinsic::ConvertInt)
                && self.chained_int_base(recv.as_ref()) == Some(true)
            {
                Some(1)
            } else {
                (self.variants(&target, recv.as_ref()) > 0).then_some(0)
            };
            let mut form = self.form(recv.as_ref(), &target, variant);
            if alias.is_some()
                && u_syntax::contracts::legacy_operator(name) == Some(symbol.name.as_str())
            {
                form.label = form.label.replacen(&symbol.name, name, 1);
            }
            let detail = self.detail(uri, offset, &target, form.label.clone());
            let priority = if name.starts_with('_') {
                "5"
            } else if target.0.starts_with("u://") {
                "3"
            } else {
                "1"
            };
            let kind = if self.python_class(&target).is_some() {
                Kind::Class
            } else {
                symbol.kind
            };
            let mut item = json!({"label":name, "kind":kind.completion_kind(),
                "detail":detail,"sortText":format!("{priority}{name}")});
            item["data"] = self.data(&target);
            let alias_call = if snippets
                && matches!(kind, Kind::Variable | Kind::Constant)
                && detail.contains('(')
                && let Some(shape) = self.alias_shape(
                    &target,
                    if target.0 == uri {
                        offset
                    } else {
                        symbol.selection.start
                    },
                ) {
                match shape {
                    AliasShape::Parameters(params) => form.params = Cow::Owned(params),
                    AliasShape::Declaration(id, receiver) => {
                        let variant = (self.variants(&id, receiver.as_ref()) > 0).then_some(0);
                        form = self.form(receiver.as_ref(), &id, variant);
                    }
                }
                true
            } else {
                false
            };
            if snippets
                && (alias_call
                    || kind.is_function()
                    || kind == Kind::Class
                    || symbol.kind == Kind::EnumMember && !symbol.params.is_empty()
                    || self.documents[&target.0]
                        .index()
                        .flow
                        .returns
                        .contains_key(&target.1))
            {
                let constructor = (symbol.kind == Kind::Class
                    && !target.0.starts_with("python://"))
                .then(|| self.callable(&target).filter(|id| id != &target))
                .flatten();
                let snippet = if pattern && kind == Kind::EnumMember {
                    form.pattern_snippet(name)
                } else if let Some(init) = constructor {
                    self.form(None, &init, None).snippet(name)
                } else if self.typed_dict(&target).is_some() {
                    format!("{name}($0)")
                } else {
                    form.snippet(name)
                };
                item["insertText"] = json!(snippet);
                item["insertTextFormat"] = json!(2);
            }
            items.insert(name.to_owned(), item);
        };
        if dot.is_some() {
            if let Some(receiver) = &recv {
                if let Some(class) = self.python_class(&receiver.symbol) {
                    if !receiver.class {
                        for &field in class.fields.values() {
                            insert(Id(receiver.symbol.0.clone(), field), None);
                        }
                    }
                    for (name, &member) in &class.methods {
                        if analysis::is_label(name) {
                            insert(Id(receiver.symbol.0.clone(), member), Some(name));
                        }
                    }
                }
                let members = self.members(&receiver.symbol);
                let operators = members
                    .iter()
                    .filter(|id| id.0 == "u://stdlib/core/interfaces.u")
                    .filter_map(|id| {
                        let name = self.symbol(id).name.as_str();
                        Some((u_syntax::contracts::legacy_operator(name)?, name))
                    })
                    .collect::<BTreeMap<_, _>>();
                for member in members {
                    if self.cancelled() {
                        return Value::Null;
                    }
                    if self.visible_member(&receiver.symbol, receiver.class, &member)
                        && (!pattern || self.symbol(&member).kind == Kind::EnumMember)
                        && (!qualified
                            || receiver.class
                                && matches!(
                                    self.symbol(&member).kind,
                                    Kind::Method | Kind::EnumMember
                                ))
                    {
                        let alias = operators.get(self.symbol(&member).name.as_str()).copied();
                        insert(member, alias);
                    }
                }
                if !qualified && !receiver.class {
                    for (n, symbol) in index.symbols.iter().enumerate() {
                        if n.is_multiple_of(64) && self.cancelled() {
                            return Value::Null;
                        }
                        if !symbol.name.starts_with(prefix)
                            || !symbol.visible(offset)
                            || !matches!(
                                symbol.kind,
                                Kind::Function
                                    | Kind::Module
                                    | Kind::Variable
                                    | Kind::Constant
                                    | Kind::Parameter
                            )
                            || index.local(&symbol.name, offset) != Some(n)
                        {
                            continue;
                        }
                        let id = Id(uri.to_owned(), n);
                        if let Some(target) = self.chain_declaration(id)
                            && self.chain_candidate(receiver, &target)
                        {
                            insert(target, Some(&symbol.name));
                        }
                    }
                    for (name, id) in &self.core {
                        if name.starts_with(prefix)
                            && index.local(name, offset).is_none()
                            && self.chain_candidate(receiver, id)
                        {
                            insert(id.clone(), None);
                        }
                    }
                }
            }
        } else {
            if type_context {
                // A shadowing function is a value. Reserved primitive
                // annotations always denote the corresponding core type.
                for (name, id) in &self.core_types {
                    if u_types::reserved_class_name(name) {
                        insert(id.clone(), None);
                    }
                }
            }
            for (id, s) in index.symbols.iter().enumerate() {
                if id.is_multiple_of(64) && self.cancelled() {
                    return Value::Null;
                }
                if s.visible(offset) && index.local(&s.name, offset) == Some(id) {
                    insert(Id(uri.to_owned(), id), None);
                }
            }
            for imp in &index.imports {
                if imp.binding.is_none()
                    && imp.scope.contains(&offset)
                    && let Some(target) = self.import_target(uri, imp)
                    && let Some(doc) = self.documents.get(&target.uri)
                {
                    for (id, s) in doc.index().symbols.iter().enumerate() {
                        if s.public && (s.top_level() || s.kind == Kind::EnumMember) {
                            insert(Id(target.uri.clone(), id), None);
                        }
                    }
                }
            }
            for id in self.core.values().chain(self.core_types.values()) {
                insert(id.clone(), None);
            }
            for word in analysis::KEYWORDS
                .iter()
                .copied()
                .chain(index.generator_keyword(&doc.text, start))
            {
                if matches!(word, "break" | "continue") && !index.in_loop(offset) {
                    continue;
                }
                if word.starts_with(prefix) {
                    items.insert(
                        word.into(),
                        json!({"label":word,"kind":14,"sortText":format!("4{word}")}),
                    );
                }
            }
            if "self".starts_with(prefix)
                && index
                    .enclosing(offset)
                    .is_some_and(|id| index.symbols[id].owner.is_some())
            {
                items.insert("self".into(), json!({"label":"self","kind":6}));
            }
            let call = self.active_call(uri, start);
            let recv = call
                .as_ref()
                .and_then(|call| self.call_context(uri, call.callee, &call.id));
            if let Some(call) = call
                && call.offer_keywords(self, doc, recv.as_ref())
            {
                let preferred = self.preferred(uri, call.callee, &call.id);
                let n = self.variants(&call.id, recv.as_ref()).max(1);
                for i in 0..n {
                    let variant = preferred.map(|k| (i + k) % n);
                    let shape = self.form(recv.as_ref(), &call.id, variant);
                    call.keywords(self, &shape, prefix, tail.starts_with(':'), &mut items);
                }
            } else if let Some(call) = self.active_callback(uri, start) {
                call.parameter_keywords(&call.id, prefix, tail.starts_with(':'), &mut items);
            }
        }
        list(items)
    }

    pub fn resolve_completion(&self, item: &Value) -> Value {
        let mut result = item.clone();
        if let Some(id) = self.symbol_from_data(&item["data"]) {
            let s = self.symbol(&id);
            // The originating request already specialized the displayed type.
            let signature = item["detail"].as_str().unwrap_or(&s.signature);
            result["detail"] = json!(signature);
            result["documentation"] = self.symbol_markup(&id, signature);
        }
        result
    }

    pub fn semantic_tokens(&self, uri: &str, doc: &Document, p: &Value) -> Value {
        let Some(region) = region(doc, p).filter(|r| !r.is_empty()) else {
            return json!({"data":[]});
        };
        let index = doc.index();
        let (mut prev_line, mut prev_col) = (0usize, 0usize);
        let mut data = Vec::new();
        let first = index.first(region.start);
        for i in first..index.tokens.len() {
            if i > first && index.shifts.contains(&(i - 1)) {
                continue;
            }
            if i % 512 == 0 && self.cancelled() {
                return Value::Null;
            }
            let t = &index.tokens[i];
            if t.span.start >= region.end {
                break;
            }
            // Keep the editor grammar's distinct documentation markers and
            // tags. A trailing ## after code is still an ordinary comment.
            if t.kind == TokenKind::Comment
                && t.text.starts_with("##")
                && doc.text[doc.line_range(doc.line(t.span.start)).start..t.span.start]
                    .trim()
                    .is_empty()
            {
                continue;
            }
            let resolved = if t.kind == TokenKind::Ident && !index.declarations.contains_key(&i) {
                self.resolve(uri, i)
            } else {
                None
            };
            let external = resolved.as_ref().map(|id| self.symbol(id).kind);
            let Some((kind, mut modifiers)) = index.semantic(i, external) else {
                continue;
            };
            if let Some(id) = resolved {
                if id.0.starts_with("u://stdlib/") {
                    modifiers |= analysis::MOD_DEFAULT_LIBRARY;
                } else if id.0.starts_with("python://")
                    && self.documents[&id.0]
                        .foreign
                        .get(&id.1)
                        .is_some_and(|field| field.readonly)
                    && index.is_member(i)
                    && !self.class_receiver(uri, i - 1)
                {
                    modifiers |= analysis::MOD_READONLY;
                }
            }
            let start = t.span.start.max(region.start);
            let last = i + usize::from(index.shifts.contains(&i));
            let end = index.tokens[last].span.end.min(region.end);
            for line in doc.line(start)..=doc.line(end) {
                let r = doc.line_range(line);
                let a = start.max(r.start);
                let b = end.min(r.end);
                if a >= b {
                    continue;
                }
                let col = doc.coordinates(a).1;
                let len = doc.text[a..b].encode_utf16().count();
                data.extend_from_slice(&[
                    (line - prev_line) as u32,
                    if line == prev_line {
                        (col - prev_col) as u32
                    } else {
                        col as u32
                    },
                    len as u32,
                    kind,
                    modifiers,
                ]);
                prev_line = line;
                prev_col = col;
            }
        }
        json!({"data":data})
    }

    pub fn inlay_hints(&self, uri: &str, doc: &Document, p: &Value) -> Value {
        let Some(region) = region(doc, p).filter(|r| !r.is_empty()) else {
            return json!([]);
        };
        let mut hints = Vec::new();
        for (n, s) in doc.index().symbols.iter().enumerate() {
            if !region.contains(&s.selection.end)
                || s.ty.is_some()
                || s.kind == Kind::Module
                || s.kind == Kind::Field && !self.active_field(uri, doc.index(), n)
            {
                continue;
            }
            if n % 64 == 0 && self.cancelled() {
                return Value::Null;
            }
            let id = Id(uri.to_owned(), n);
            if (s.initializer.is_some()
                || doc.index().flow.bindings.contains_key(&n)
                || doc.index().flow.lambda_inputs.contains_key(&n)
                || doc.index().flow.patterns.contains_key(&n))
                && let Some(ty) = self.binding_label(&id, uri, s.selection.start)
            {
                hints.push(json!({"position":doc.position(s.selection.end),"label":format!(": {ty}"),"kind":1}));
            }
        }
        for call in &doc.index().calls {
            if !call.arguments.iter().any(|r| region.contains(&r.start)) {
                continue;
            }
            let Some(form) = self.call_form(uri, call.callee) else {
                continue;
            };
            let supplied = doc.index().flow.supplied(call);
            for (slot, param) in supplied.slots.iter().zip(form.params.iter()) {
                let name = param.name.as_str();
                let arg = slot.span;
                if !matches!(
                    param.kind,
                    ParameterKind::PositionalOrNamed | ParameterKind::PositionalOnly
                ) || !region.contains(&arg.start)
                    || !slot.direct
                    || slot.name.is_some()
                    || doc.text[arg.clone()] == *name
                    || !analysis::is_label(name)
                {
                    continue;
                }
                hints.push(json!({"position":doc.position(arg.start),"label":format!("{name}:"),"kind":2,"paddingRight":true}));
            }
        }
        hints.sort_by_key(|v| {
            (
                v["position"]["line"].as_u64(),
                v["position"]["character"].as_u64(),
            )
        });
        Value::Array(hints)
    }

    pub fn document_links(&self, uri: &str, doc: &Document) -> Value {
        let mut links = Vec::new();
        for import in &doc.index().imports {
            let Some(target) = self.import_target(uri, import) else {
                continue;
            };
            let link = self
                .documents
                .get(&target.uri)
                .and_then(|d| d.module_source.as_deref())
                .map_or(target.uri, path_to_uri);
            links.push(json!({"range":doc.range(import.selection.clone()),"target":link}));
        }
        self.append_doc_links(uri, doc, &mut links);
        Value::Array(links)
    }

    pub fn folding_ranges(&self, doc: &Document) -> Value {
        let index = doc.index();
        let mut seen = HashSet::new();
        let mut folds = Vec::new();
        let mut add = |start: usize, end: usize| {
            if end > start && seen.insert((start, end)) {
                folds.push(json!({"startLine":start,"endLine":end}));
            }
        };
        for (i, t) in index.tokens.iter().enumerate() {
            if let Some(&j) = index.pairs.get(&i)
                && i < j
            {
                add(doc.line(t.span.start), doc.line(index.tokens[j].span.end));
            } else if t.kind == TokenKind::String {
                add(doc.line(t.span.start), doc.line(t.span.end));
            }
        }
        Value::Array(folds)
    }

    pub fn selection_ranges(&self, doc: &Document, p: &Value) -> Value {
        let index = doc.index();
        let mut results = Vec::new();
        for pos in p["positions"].as_array().into_iter().flatten() {
            let Some(offset) = doc.checked_offset(pos) else {
                return Value::Null;
            };
            let mut spans = Vec::new();
            if let Some(t) = index.tokens.get(index.first(offset))
                && t.span.contains(&offset)
            {
                spans.push(t.span.clone());
            }
            spans.push(doc.line_range(doc.line(offset)));
            for (&i, &j) in &index.pairs {
                if i < j
                    && index.tokens[i].span.start <= offset
                    && offset < index.tokens[j].span.end
                {
                    spans.push(index.tokens[i].span.start..index.tokens[j].span.end);
                }
            }
            spans.extend(
                index
                    .symbols
                    .iter()
                    .filter(|s| s.range.contains(&offset))
                    .map(|s| s.range.clone()),
            );
            spans.sort_by_key(|r| std::cmp::Reverse(r.len()));
            let mut result = json!({"range":doc.full_range()});
            let mut outer = 0..doc.text.len();
            for span in spans {
                if span != outer && span.start >= outer.start && span.end <= outer.end {
                    result = json!({"range":doc.range(span.clone()),"parent":result});
                    outer = span;
                }
            }
            results.push(result);
        }
        Value::Array(results)
    }
}
