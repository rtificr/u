//! Associate source comments with parser spans. Never infer visibility or
//! member ownership from indentation, names or a search through source text.
use super::{Implementation, Item, Reference, Source, signatures};
use miette::Result;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use u_syntax::{
    Decorator, Documentation, EnumVariantKind, InterfaceItem, InterfaceMethod, Program, Span, Stmt,
    UseTree, documentation, module_documentation,
};

fn qualified(owner: &str, name: &str) -> String {
    if owner.is_empty() {
        name.into()
    } else {
        format!("{owner}.{name}")
    }
}

struct File<'a> {
    path: &'a str,
    text: &'a str,
    breaks: Vec<usize>,
}

impl<'a> File<'a> {
    fn new(path: &'a str, text: &'a str) -> Self {
        Self {
            path,
            text,
            breaks: text.match_indices('\n').map(|(i, _)| i).collect(),
        }
    }

    fn raw(&self, span: &Span) -> &'a str {
        self.text[span.clone()].trim_end()
    }

    fn item(
        &self,
        owner: &str,
        name: &str,
        kind: &'static str,
        span: &Span,
        decorators: &[Decorator],
    ) -> Item {
        let offset = decorators.first().map_or(span.start, |d| d.span.start);
        let docs = documentation(self.text, offset).unwrap_or_default();
        let mut id = qualified(owner, name);
        let group = match (owner, kind) {
            ("", "function") => {
                if matches!(name, "bool" | "str" | "int" | "float") {
                    id = format!("prelude.{name}");
                }
                "Prelude"
            }
            ("", "interface") => "Interfaces",
            ("", "module") => "Modules",
            ("", _) => "Types",
            _ => owner,
        };
        let code = self.raw(span);
        let mut item = Item {
            id,
            name: name.into(),
            kind,
            group: group.into(),
            signature: code.into(),
            constructor_signature: None,
            overloads: Vec::new(),
            qualified_signatures: Vec::new(),
            chain_signatures: Vec::new(),
            chained_functions: Vec::new(),
            implementations: Vec::new(),
            alternate_names: Vec::new(),
            inferred: false,
            intrinsic: false,
            summary: String::new(),
            docs: String::new(),
            effects: Vec::new(),
            related: Vec::new(),
            alias: None,
            returns: None,
            source: Source {
                path: self.path.into(),
                line: 1 + self.breaks.partition_point(|p| *p < span.start),
                code: code.into(),
            },
        };
        item.document(docs);
        item
    }

    fn module(&self, out: &mut Vec<Item>, name: &str, source: Option<&Span>) {
        let Some(docs) = module_documentation(self.text) else {
            return;
        };
        let offset = self.text.find("##!").unwrap_or(0);
        let mut item = self.item("", name, "module", source.unwrap_or(&(offset..offset)), &[]);
        item.signature = format!("module {name}");
        item.source.code.clear();
        item.document(docs);
        out.push(item);
    }

    fn method(&self, owner: &str, receiver: Option<&str>, method: &InterfaceMethod) -> Item {
        let mut item = self.item(owner, &method.name, "method", &method.span, &[]);
        item.function(self.raw(&method.span), &method.return_type, false, None);
        if let Some(receiver) = receiver {
            item.qualify(receiver);
        }
        item
    }

    fn member(
        &self,
        owner: &str,
        statement: &Stmt,
        receiver: Option<&str>,
        enumeration: bool,
    ) -> Option<Item> {
        let mut item = match statement {
            Stmt::Def {
                name,
                span,
                decorators,
                lang,
                body,
                return_type,
                params,
                public,
                ..
            } => {
                let type_name = owner.rsplit('.').next().unwrap_or(owner);
                let bound = enumeration && signatures::binds_enum(type_name, params);
                let kind = if receiver.is_none() || (enumeration && !bound) {
                    "function"
                } else {
                    "method"
                };
                let mut item = self.item(owner, name, kind, span, decorators);
                let header = self.text[span.start..body.span.start].trim_end();
                item.function(header, return_type, bound, lang.as_deref());
                if enumeration {
                    let full = signatures::declaration(header, return_type, false, false);
                    item.qualified_signatures
                        .push(signatures::qualified(&full, type_name, None));
                } else if let Some(ty) = receiver {
                    item.qualify(ty);
                }
                item.public(*public);
                item
            }
            Stmt::Let {
                name,
                annotation,
                span,
                decorators,
                constant,
                public,
                ..
            } => {
                let kind = if *constant { "constant" } else { "variable" };
                let mut item = self.item(owner, name, kind, span, decorators);
                item.signature = format!("{} {name}", if *constant { "const" } else { "let" });
                if let Some(ty) = annotation {
                    item.signature
                        .push_str(&format!(": {}", signatures::ty(ty)));
                }
                // Initializers can contain private data and do not form part of a binding's API.
                item.source.code.clear();
                item.public(*public);
                item
            }
            _ => return None,
        };
        if item.kind == "variable" && receiver.is_some() {
            item.kind = "field";
        }
        Some(item)
    }
}

impl Item {
    fn constructor(&mut self, header: &str, receiver: &str) {
        // Construction preserves the initializer's parameter modes and
        // defaults, but returns the instance.
        let call = signatures::declaration(header, receiver, false, false);
        self.constructor_signature = call
            .split_once("init")
            .map(|(_, tail)| format!("{}{}", self.name, tail.trim_start()));
    }

    fn document(&mut self, docs: Documentation) {
        let mut summary = Vec::new();
        let mut lines = docs.text.lines().peekable();
        while let Some(line) = lines.peek().copied() {
            if line.trim().is_empty()
                || line.starts_with('#')
                || line.starts_with("```")
                || line.starts_with("~~~")
            {
                break;
            }
            summary.push(line.trim());
            lines.next();
        }
        self.summary = summary.join(" ");
        self.docs = lines.collect::<Vec<_>>().join("\n").trim().to_owned();
        self.effects = docs.effects;
        self.related = docs.related;
        self.alias = docs.alias;
    }

    fn function(&mut self, raw: &str, returns: &str, receiver: bool, intrinsic: Option<&str>) {
        self.intrinsic = intrinsic.is_some();
        let mut forms = intrinsic
            .map(|link| signatures::intrinsic(link, &self.name, returns))
            .unwrap_or_default()
            .into_iter();
        self.signature = forms.next().unwrap_or_else(|| {
            signatures::declaration(raw, returns, receiver, intrinsic.is_some())
        });
        self.overloads = forms.collect();
        self.returns = Some(returns.to_owned());
    }

    fn qualify(&mut self, receiver: &str) {
        let owner = receiver.split('<').next().unwrap_or(receiver);
        self.qualified_signatures = self
            .signatures()
            .map(|signature| signatures::qualified(signature, owner, Some(receiver)))
            .collect();
    }

    fn public(&mut self, public: bool) {
        if public {
            self.signature.insert_str(0, "pub ");
            if !self.source.code.is_empty() {
                self.source.code.insert_str(0, "pub ");
            }
        }
    }

    fn container(&mut self, public: bool) {
        if let Some(token) = u_syntax::lex_recovering(&self.signature)
            .into_iter()
            .find(|token| matches!(token.kind, u_syntax::TokenKind::LBrace))
        {
            self.signature.truncate(token.span.start);
            self.signature.truncate(self.signature.trim_end().len());
        }
        // Members have their own source panels. A whole class body would
        // repeat them all and include the private initializers of fields.
        self.source.code = self.signature.clone();
        self.public(public);
    }
}

/// Item positions are stable from extraction through local type analysis.
#[derive(Default)]
pub(super) struct Deferred {
    pub bindings: HashMap<Span, usize>,
    pub classes: HashMap<usize, usize>,
}

/// A known class without an initializer accepts zero arguments. A missing
/// entry means the contract is unknown. Keep the original parameter syntax,
/// since checked callable types do not retain the source of default values.
pub(super) type Constructors<'a> = HashMap<(&'a str, usize), Option<Rc<str>>>;

fn imports(tree: &UseTree, local: &str) -> bool {
    match tree {
        UseTree::Path { path, alias } => alias
            .as_ref()
            .or_else(|| path.last())
            .is_some_and(|name| name == local),
        UseTree::Wildcard { .. } => true,
        UseTree::Group { items, .. } => items.iter().any(|item| imports(item, local)),
    }
}

impl Deferred {
    pub fn constructors<'a>(
        &self,
        source: &'a str,
        text: &str,
        program: &Program,
        analysis: &u_types::Analysis,
        known: &mut Constructors<'a>,
        items: &mut [Item],
    ) {
        let mut declared = HashMap::new();
        let mut invalid_imports = Vec::new();
        for stmt in &program.items {
            if let Stmt::Use { tree, span, .. } = stmt
                && analysis
                    .errors
                    .iter()
                    .any(|error| span.contains(&error.span.offset()))
            {
                invalid_imports.push(tree);
            }
            let (Stmt::Class { name, body, .. }
            | Stmt::Impl {
                target: name, body, ..
            }) = stmt
            else {
                continue;
            };
            for method in body {
                if let Stmt::Def {
                    name: method_name, ..
                } = method
                    && method_name == "init"
                {
                    declared.insert(name, method);
                }
            }
        }
        // Imported classes have already been checked. Local classes must be
        // declared before their subclasses. A missing or cyclic edge therefore
        // never needs another walk or a guess based on an unqualified name.
        for stmt in &program.items {
            let Stmt::Class {
                name,
                superclass,
                type_params,
                span,
                lang: None,
                decorators,
                ..
            } = stmt
            else {
                continue;
            };
            if !decorators.is_empty() {
                continue;
            }
            let header = if let Some(Stmt::Def { span, body, .. }) = declared.get(name) {
                Some(Rc::from(&text[span.start..body.span.start]))
            } else if let Some(base) = superclass {
                // Recovery can retain the first of two conflicting imports.
                if invalid_imports.iter().any(|tree| imports(tree, base)) {
                    continue;
                }
                let Some(parent) = analysis
                    .exports
                    .class_parent_location(source, name, span.start)
                else {
                    continue;
                };
                let Some(inherited) = known.get(&parent) else {
                    continue;
                };
                inherited.clone()
            } else {
                None
            };
            if let Some(&index) = self.classes.get(&span.start) {
                let receiver = signatures::applied(name, type_params);
                if let Some(header) = &header {
                    items[index].constructor(header, &receiver);
                } else {
                    items[index].constructor_signature = Some(format!("{name}() -> {receiver}"));
                }
            }
            let inherited = if !type_params.is_empty()
                && let Some(Stmt::Def {
                    params,
                    type_params: local,
                    span: init,
                    ..
                }) = declared.get(name)
                && let Some(raw) = &header
            {
                Some(Rc::from(signatures::inherited_initializer(
                    raw,
                    init.start,
                    &program.annotations,
                    params,
                    type_params,
                    local,
                )))
            } else {
                header
            };
            known.insert((source, span.start), inherited);
        }
    }
}

pub(super) fn unit(
    reference: &mut Reference,
    path: &str,
    text: &str,
    module: &str,
    program: &Program,
    private: bool,
) -> Deferred {
    let file = File::new(path, text);
    let mut deferred = Deferred::default();
    let mut record = |statement: &Stmt, index| {
        if let Stmt::Let {
            annotation: None,
            value,
            ..
        } = statement
        {
            deferred.bindings.insert(value.span.clone(), index);
        }
    };
    let out = &mut reference.items;
    let core = module.is_empty();
    if !core {
        file.module(out, module, None);
    }
    let start = out.len();
    let mut visible = HashMap::new();
    for stmt in &program.items {
        let (name, kind, span, decorators, public) = match stmt {
            Stmt::Def { public, .. } | Stmt::Let { public, .. } => {
                if (*public || private)
                    && let Some(item) = file.member(module, stmt, None, false)
                {
                    record(stmt, out.len());
                    out.push(item);
                }
                continue;
            }
            Stmt::ExternC { functions, .. } if private => {
                for function in functions {
                    let mut item =
                        file.item(module, &function.name, "function", &function.span, &[]);
                    item.returns = Some(function.return_type.clone());
                    out.push(item);
                }
                continue;
            }
            Stmt::Class {
                name,
                span,
                decorators,
                public,
                ..
            } => (name, "class", span, decorators, *public),
            Stmt::Enum {
                name,
                span,
                decorators,
                public,
                ..
            } => (name, "enum", span, decorators, *public),
            Stmt::Interface {
                name,
                span,
                decorators,
                public,
                ..
            } => (name, "interface", span, decorators, *public),
            Stmt::Mod {
                paths,
                decorators,
                span,
                public,
            } if *public || private => {
                for path in paths {
                    let Some(name) = path.last() else {
                        continue;
                    };
                    let mut item = file.item(module, name, "module", span, decorators);
                    item.signature = format!("mod {}", path.join("."));
                    item.public(*public);
                    out.push(item);
                }
                continue;
            }
            _ => continue,
        };
        if !public && !private {
            continue;
        }
        let mut parent = file.item(module, name, kind, span, decorators);
        parent.container(public);
        if matches!(stmt, Stmt::Class { lang: None, .. }) {
            deferred.classes.insert(span.start, out.len());
        }
        let owner = parent.id.clone();
        visible.insert(name.as_str(), out.len());
        out.push(parent);
        match stmt {
            Stmt::Class {
                body, type_params, ..
            } => {
                let receiver = signatures::applied(name, type_params);
                for member in body {
                    if let Some(item) = file.member(&owner, member, Some(&receiver), false) {
                        record(member, out.len());
                        out.push(item);
                    }
                }
            }
            Stmt::Enum {
                variants,
                methods,
                type_params,
                ..
            } => {
                let receiver = signatures::applied(name, type_params);
                for variant in variants {
                    let mut item = file.item(
                        &owner,
                        &variant.name,
                        "variant",
                        &variant.declaration_span,
                        &[],
                    );
                    // Newlines can separate fields. Make separators explicit
                    // before folding the header onto a single line.
                    let prefix = &text[variant.declaration_span.start..variant.span.end];
                    let path = format!("{name}::{}", variant.name);
                    let (declaration, qualified) = match &variant.kind {
                        EnumVariantKind::Unit => (prefix.to_owned(), format!("{path}: {receiver}")),
                        EnumVariantKind::Tuple(fields) => {
                            let fields = signatures::ty(&fields.join(", "));
                            let marker = if fields.is_empty() { "" } else { ", /" };
                            (
                                format!("{prefix}({fields})"),
                                format!("{path}({fields}{marker}) -> {receiver}"),
                            )
                        }
                        EnumVariantKind::Fields(fields) => {
                            let fields = fields
                                .iter()
                                .map(|(name, ty)| format!("{name}: {}", signatures::ty(ty)))
                                .collect::<Vec<_>>()
                                .join(", ");
                            let marker = if fields.is_empty() { "" } else { "*, " };
                            (
                                format!("{prefix} {{ {fields} }}"),
                                format!("{path}({marker}{fields}) -> {receiver}"),
                            )
                        }
                    };
                    item.signature = declaration;
                    item.qualified_signatures.push(qualified);
                    out.push(item);
                }
                for method in methods {
                    if let Some(item) = file.member(&owner, method, Some(&receiver), true) {
                        out.push(item);
                    }
                }
            }
            Stmt::Interface {
                methods,
                type_params,
                ..
            } => {
                let receiver = signatures::applied(name, type_params);
                out.extend(
                    methods
                        .iter()
                        .map(|method| file.method(&owner, Some(&receiver), method)),
                );
            }
            _ => unreachable!(),
        }
    }
    // Operator implementations in the bundled library point at the methods
    // already declared by their owners. Local impls may define new methods.
    let mut seen: HashSet<_> = out[start..].iter().map(|i| i.id.clone()).collect();
    for stmt in &program.items {
        let Stmt::Impl {
            target,
            target_args,
            interface,
            interface_args,
            body,
            callable,
            span,
            ..
        } = stmt
        else {
            continue;
        };
        let Some(&parent) = visible.get(target.as_str()) else {
            continue;
        };
        let owner = qualified(module, target);
        let receiver = signatures::applied(target, target_args);
        let signature = if let Some(function) = callable {
            let raw = text[span.start..function.body.span.start]
                .trim_end()
                .trim_end_matches(':');
            let contract = signatures::declaration(raw, &function.return_type, false, false);
            format!("{contract} for {receiver}")
        } else {
            let trait_name = signatures::applied(interface, interface_args);
            format!("impl {trait_name} for {receiver}")
        };
        let mut methods = Vec::new();
        for method in body {
            if let Some(item) = file.member(&owner, method, Some(&receiver), false) {
                methods.push(item.id.clone());
                if seen.insert(item.id.clone()) {
                    record(method, out.len());
                    out.push(item);
                }
            }
        }
        out[parent].implementations.push(Implementation {
            signature,
            methods,
            interface: callable.is_none().then(|| qualified(module, interface)),
        });
    }
    deferred
}

pub(super) fn interface(
    reference: &mut Reference,
    path: &str,
    text: &str,
) -> Result<u_syntax::InterfaceProgram> {
    let file = File::new(path, text);
    let program = u_syntax::parse_interface(path, text)?;
    let owner = program.module.join(".");
    let out = &mut reference.items;
    file.module(out, &owner, Some(&program.module_span));
    for stmt in &program.items {
        match stmt {
            InterfaceItem::Function {
                name,
                span,
                return_type,
                ..
            } => {
                let mut item = file.item(&owner, name, "function", span, &[]);
                item.function(file.raw(span), return_type, false, None);
                out.push(item);
            }
            InterfaceItem::Class {
                name,
                span,
                type_params,
                fields,
                field_spans,
                methods,
                ..
            } => {
                let mut item = file.item(&owner, name, "class", span, &[]);
                item.container(false);
                if let Some(init) = methods.iter().find(|m| m.name == "init") {
                    item.constructor(
                        file.raw(&init.span),
                        &signatures::applied(name, type_params),
                    );
                }
                let class = item.id.clone();
                out.push(item);
                for ((name, _, _), span) in fields.iter().zip(field_spans) {
                    out.push(file.item(&class, name, "field", span, &[]));
                }
                // Foreign methods are only available on a bound instance.
                out.extend(
                    methods
                        .iter()
                        .map(|method| file.method(&class, None, method)),
                );
            }
            InterfaceItem::Value {
                name,
                span,
                constant,
                ..
            } => {
                out.push(file.item(
                    &owner,
                    name,
                    if *constant { "constant" } else { "variable" },
                    span,
                    &[],
                ));
            }
        }
    }
    Ok(program)
}
