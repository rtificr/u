//! Associate source comments with parser spans. Never infer visibility or
//! member ownership from indentation, names or a search through source text.
use super::{Item, Reference, Source, signatures};
use miette::Result;
use std::collections::HashSet;
use u_syntax::{
    Decorator, Documentation, InterfaceItem, InterfaceMethod, Program, Span, Stmt, documentation,
    module_documentation,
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

    fn method(&self, owner: &str, method: &InterfaceMethod) -> Item {
        let mut item = self.item(owner, &method.name, "method", &method.span, &[]);
        item.function(self.raw(&method.span), &method.return_type, false, None);
        item
    }

    fn member(&self, owner: &str, statement: &Stmt, receiver: bool) -> Option<Item> {
        let mut item = match statement {
            Stmt::Def {
                name,
                span,
                decorators,
                lang,
                body,
                return_type,
                public,
                ..
            } => {
                let kind = if owner.is_empty() {
                    "function"
                } else {
                    "method"
                };
                let mut item = self.item(owner, name, kind, span, decorators);
                let header = self.text[span.start..body.span.start].trim_end();
                item.function(header, return_type, receiver, lang.as_deref());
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
                    item.signature.push_str(&format!(": {ty}"));
                }
                // Initializers can contain private data and do not form part of a binding's API.
                item.source.code.clear();
                item.public(*public);
                item
            }
            _ => return None,
        };
        if item.kind == "variable" && !owner.is_empty() {
            item.kind = "field";
        }
        Some(item)
    }
}

impl Item {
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
        self.signature = signatures::declaration(raw, returns, receiver, intrinsic);
        self.returns = Some(returns.to_owned());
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
        if let Some((header, _)) = self.signature.split_once('{') {
            self.signature = header.trim().to_owned();
        }
        // Members have their own source panels. A whole class body would
        // repeat them all and include the private initializers of fields.
        self.source.code = self.signature.clone();
        self.public(public);
    }
}

pub(super) fn unit(
    reference: &mut Reference,
    path: &str,
    text: &str,
    module: &str,
    program: &Program,
    private: bool,
) {
    let file = File::new(path, text);
    let out = &mut reference.items;
    let core = module.is_empty();
    if !core {
        file.module(out, module, None);
    }
    let start = out.len();
    let mut visible = HashSet::new();
    for stmt in &program.items {
        let (name, kind, span, decorators, public) = match stmt {
            Stmt::Def { public, .. } | Stmt::Let { public, .. } => {
                if (*public || private)
                    && let Some(mut item) = file.member(module, stmt, false)
                {
                    if item.kind == "method" {
                        item.kind = "function";
                    } else if item.kind == "field" {
                        item.kind = "variable";
                    }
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
        let owner = parent.id.clone();
        visible.insert(name.as_str());
        out.push(parent);
        match stmt {
            Stmt::Class { body, .. } => {
                for member in body {
                    if let Some(item) = file.member(&owner, member, false) {
                        out.push(item);
                    }
                }
            }
            Stmt::Enum {
                variants, methods, ..
            } => {
                for variant in variants {
                    out.push(file.item(
                        &owner,
                        &variant.name,
                        "variant",
                        &variant.declaration_span,
                        &[],
                    ));
                }
                for method in methods {
                    if let Some(item) = file.member(&owner, method, true) {
                        out.push(item);
                    }
                }
            }
            Stmt::Interface { methods, .. } => {
                out.extend(methods.iter().map(|method| file.method(&owner, method)));
            }
            _ => unreachable!(),
        }
    }
    // Operator implementations in the bundled library point at the methods
    // already declared by their owners. Local impls may define new methods.
    if !core {
        let mut seen: HashSet<_> = out[start..].iter().map(|i| i.id.clone()).collect();
        for stmt in &program.items {
            if let Stmt::Impl { target, body, .. } = stmt
                && visible.contains(target.as_str())
            {
                let owner = qualified(module, target);
                for method in body {
                    if let Some(item) = file.member(&owner, method, false)
                        && seen.insert(item.id.clone())
                    {
                        out.push(item);
                    }
                }
            }
        }
    }
}

pub(super) fn interface(reference: &mut Reference, path: &str, text: &str) -> Result<()> {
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
                fields,
                field_spans,
                methods,
                ..
            } => {
                let mut item = file.item(&owner, name, "class", span, &[]);
                item.container(false);
                let class = item.id.clone();
                out.push(item);
                for ((name, _, _), span) in fields.iter().zip(field_spans) {
                    out.push(file.item(&class, name, "field", span, &[]));
                }
                out.extend(methods.iter().map(|method| file.method(&class, method)));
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
    Ok(())
}
