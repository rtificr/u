//! Static Python language-service input for an open U document.
//!
//! Only the U parser and its lexical bindings participate here. We never
//! read a .py/.pyi, inspect a Python object or run this text. The client
//! opens it in memory in a separate Python language server. Links restrict
//! queries and diagnostics to the parts of U that actually depend on Python.
//! Unsupported U constructs become opaque values, never fabricated APIs.

use crate::{
    document::Document,
    index::{Import, Index},
    server::Server,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use u_syntax::{BindingPattern, Expr, ExprKind, Span, Stmt};

mod bridge;
mod expressions;
mod modules;
mod signatures;
mod subclasses;
use expressions::operator;

impl Server {
    pub fn python_projection(&self, params: &Value) -> Option<Value> {
        let uri = params["uri"].as_str()?;
        let doc = self.documents.get(uri)?;
        if !self.open.contains(uri)
            || doc.version? != params["version"].as_i64()?
            || doc.index().is_interface
            || doc.text.len() > 512 * 1024
            || doc.index().imports.is_empty() && doc.index().masked_dots.is_empty()
        {
            return None;
        }
        let mut graph = modules::Graph::new(self.environment(Some(uri))?);
        let links = graph.project(self, uri, uri)?;
        if links.is_empty() || links.len() > 24_000 || self.cancelled() {
            return None;
        }
        Some(json!({
            "version":doc.version, "interpreter":graph.environment.1,
            "text":graph.lines.join("\n"), "links":links,
            "dependencies":graph.dependencies.keys().collect::<Vec<_>>()
        }))
    }
}

struct Projection<'a> {
    server: &'a Server,
    uri: &'a str,
    doc: &'a Document,
    index: &'a Index,
    annotations: &'a [u_syntax::TypeExpr],
    imports: Vec<&'a Import>,
    dynamic: HashMap<usize, &'a Import>,
    wildcards: Vec<&'a Span>,
    foreign: HashSet<usize>,
    classes: subclasses::Classes<'a>,
    inputs: modules::Dependencies,
    inline_imports: Option<usize>,
    primary: bool,
    lines: Vec<String>,
    links: Vec<Value>,
    indent: usize,
    col: usize,
}

#[derive(Clone, Copy)]
struct Point(usize, usize);

impl Projection<'_> {
    // U blocks can introduce fresh bindings in the same function. Preserve
    // their identity in Python's function-level scope. Share the spelling
    // rules with export-pyi instead of keeping another list of keywords.
    fn symbol_label(&self, id: usize) -> String {
        use crate::analysis::SymbolKind as Kind;
        let symbol = &self.index.symbols[id];
        let name = &symbol.name;
        if !u_project::python_export::ident(name) && symbol.kind == Kind::Parameter {
            return format!("_u_local_0_{name}");
        }
        if !u_project::python_export::ident(name)
            || name.starts_with("_u_local_")
            || name.starts_with("_u_export_")
            || name.starts_with("_u_scope_")
            || name.starts_with("_u_module_")
            || name.starts_with("__u_")
            || matches!(name.as_str(), "_u_builtins" | "_u_Callable")
            || (matches!(symbol.kind, Kind::Variable | Kind::Constant | Kind::Module)
                && self.index.named(name).next() != Some(id))
        {
            return format!("_u_local_{}_{name}", id + 1);
        }
        name.clone()
    }

    fn name_at(&self, name: &str, at: usize) -> String {
        self.index
            .declarations
            .get(&self.index.first(at))
            .copied()
            .filter(|&id| self.index.symbols[id].name == name)
            .or_else(|| self.index.local(name, at))
            .map_or_else(|| name.to_owned(), |id| self.symbol_label(id))
    }

    fn line(&mut self, s: &str) {
        self.lines.push("    ".repeat(self.indent));
        self.col = 4 * self.indent;
        self.push(s);
    }

    fn point(&self) -> Point {
        Point(self.lines.len() - 1, self.col)
    }

    fn push(&mut self, s: &str) {
        debug_assert!(!s.contains(['\r', '\n']));
        self.lines.last_mut().unwrap().push_str(s);
        self.col += s.encode_utf16().count();
    }

    // Wire format [role, start line, start column, end line, end column,
    // generated line, start column, end column]. All positions use UTF-16.
    fn link(&mut self, kind: &str, span: &Span, point: Point, end: usize) {
        let len = self.doc.text.len();
        if !self.primary
            || point.0 >= self.lines.len()
            || span.start > len
            || self.links.len() > 24_000
        {
            return;
        }
        let (line, start) = self.doc.coordinates(span.start);
        let (last, finish) = self.doc.coordinates(span.end.min(len));
        self.links.push(json!([
            kind, line, start, last, finish, point.0, point.1, end
        ]));
    }

    fn token(&mut self, kind: &str, span: &Span, text: &str) {
        let start = self.point();
        self.push(text);
        self.link(kind, span, start, self.col);
    }

    fn bind(&mut self, span: &Span, point: Point, foreign: bool, role: &str) {
        let i = self.index.first(span.start);
        if let Some(&id) = self.index.declarations.get(&i) {
            if foreign {
                self.foreign.insert(id);
                self.link(role, span, point, point.1 + self.symbol_label(id).len());
            } else {
                self.foreign.remove(&id);
            }
        }
    }

    fn python_name(&self, name: &str, offset: usize) -> bool {
        if let Some(id) = self.index.local(name, offset) {
            return self.foreign.contains(&id);
        }
        self.wildcards.iter().any(|scope| scope.contains(&offset))
    }

    fn import(&mut self, import: &Import, statement: &Span) {
        let Some((name, path)) = import.path.split_last() else {
            return;
        };
        let Some(id) = import.binding else {
            self.line("from ");
            self.token("import", &import.selection, &import.path.join("."));
            self.push(" import *");
            return;
        };
        let symbol = &self.index.symbols[id];
        if path.is_empty() || import.dynamic {
            self.line("import ");
            self.token("import", &import.selection, &import.path.join("."));
        } else {
            self.line("from ");
            let label = path.join(".");
            // A grouped U import can share the same module path across a
            // number of branches. Only map it if the tokens match exactly.
            if let Some(i) = self.index.find(&path[0], statement)
                && path.iter().enumerate().all(|(n, part)| {
                    self.index.token(i + n * 2) == part
                        && (n == 0 || self.index.token(i + n * 2 - 1) == ".")
                })
            {
                let first = self.index.tokens[i].span.start;
                let last = self.index.tokens[i + (path.len() - 1) * 2].span.end;
                self.token("import", &(first..last), &label);
            } else {
                self.push(&label);
            }
            self.push(" import ");
            self.token("import", &import.selection, name);
        }
        let label = self.symbol_label(id);
        if import.selection != symbol.selection || label != symbol.name {
            self.push(" as ");
            self.token("value", &symbol.selection, &label);
        }
    }

    fn body(&mut self, items: &[Stmt], tail: bool) -> bool {
        let first = self.lines.len();
        let mut result = false;
        for (i, s) in items.iter().enumerate() {
            match s {
                Stmt::Use { span, .. } => {
                    let start = self
                        .imports
                        .partition_point(|i| i.selection.start < span.start);
                    for j in start..self.imports.len() {
                        let import = self.imports[j];
                        if import.selection.start >= span.end {
                            break;
                        }
                        if !import.dynamic {
                            self.import(import, span);
                        }
                    }
                }
                Stmt::Let {
                    name,
                    value,
                    span,
                    annotation,
                    decorators,
                    ..
                } => {
                    let Some(i) = self.index.find(name, span) else {
                        continue;
                    };
                    let selection = &self.index.tokens[i].span;
                    if let Some(&id) = self.index.declarations.get(&i)
                        && let Some(class) = self.classes.definitions.remove(&id)
                    {
                        self.subclass(id, &self.symbol_label(id), selection, class);
                        continue;
                    }
                    if let Some(import) = self
                        .index
                        .declarations
                        .get(&i)
                        .and_then(|id| self.dynamic.get(id))
                    {
                        self.import(import, span);
                        continue;
                    }
                    self.line("");
                    let position = self.point();
                    self.push(&self.name_at(name, selection.start));
                    let typed = annotation
                        .as_deref()
                        .is_some_and(|ty| self.annotation(ty, selection.end));
                    self.push(" = ");
                    let decorated = self.decorators(decorators, true);
                    let origin = self.expr(value);
                    if decorated {
                        self.push(&")".repeat(decorators.len()));
                    }
                    self.bind(
                        selection,
                        position,
                        typed || origin || decorated,
                        if annotation.is_none() {
                            "binding"
                        } else {
                            "value"
                        },
                    );
                }
                Stmt::Unpack { pattern, value, .. } | Stmt::UnpackAssign { pattern, value, .. } => {
                    self.line("");
                    let mut targets = vec![];
                    self.pattern(pattern, &mut targets);
                    self.push(" = ");
                    let origin = self.expr(value);
                    self.bind_pattern(targets, origin);
                }
                Stmt::Def {
                    name,
                    params,
                    return_type,
                    body,
                    span,
                    decorators,
                    ..
                } => {
                    if self.classes.callbacks.contains(&span.start) {
                        continue;
                    }
                    let function = self
                        .index
                        .find(name, span)
                        .and_then(|i| self.index.declarations.get(&i));
                    let label = function.map_or_else(|| name.clone(), |&id| self.symbol_label(id));
                    let decorated = self.decorators(decorators, false);
                    self.line(&format!("def {label}("));
                    self.params(params, false, false);
                    self.push(")");

                    let typed = self.result(return_type, body.span.start);
                    self.push(":");
                    let returns = self.suite(body, return_type != "()");
                    if (returns || typed || decorated)
                        && let Some(id) = function
                    {
                        self.foreign.insert(*id);
                    }
                }
                Stmt::Class { name, body, .. } => {
                    self.line(&format!("class {name}:"));
                    self.indent += 1;
                    self.body(body, false);
                    self.indent -= 1;
                }
                Stmt::Return { value, .. } | Stmt::Yield { value, .. } => {
                    self.line(match s {
                        Stmt::Yield {
                            delegated: true, ..
                        } => "yield from ",
                        Stmt::Yield { .. } => "yield ",
                        _ => "return ",
                    });
                    if let Some(value) = value {
                        result |= self.expr(value);
                    }
                }
                Stmt::Expr(expr) => result |= self.statement(expr, tail && i + 1 == items.len()),
                _ => {}
            }
        }
        if self.lines.len() == first {
            self.line("pass");
        }
        result
    }

    fn suite(&mut self, expr: &Expr, tail: bool) -> bool {
        self.indent += 1;
        let origin = match &expr.kind {
            ExprKind::Block(items) => self.body(items, tail),
            ExprKind::GeneratorBody(items) => self.body(items, false),
            _ => self.statement(expr, tail),
        };
        self.indent -= 1;
        origin
    }

    fn statement(&mut self, expr: &Expr, tail: bool) -> bool {
        use ExprKind::*;
        match &expr.kind {
            For {
                binding,
                iterable,
                body,
            } => {
                let before = self.foreign.clone();
                self.line("for ");
                let mut targets = vec![];
                self.pattern(binding, &mut targets);
                self.push(" in ");
                let origin = self.expr(iterable);
                self.bind_pattern(targets, origin);
                self.push(":");
                let returns = self.suite(body, false);
                // The loop might not run. Let Pyright decide which path
                // reaches a use, retaining query links for either origin.
                self.foreign.extend(before);
                returns
            }
            With {
                manager,
                binding,
                body,
            } => {
                self.line("with ");
                let origin = self.expr(manager);
                if let Some(pattern) = binding {
                    self.push(" as ");
                    let mut targets = vec![];
                    self.pattern(pattern, &mut targets);
                    self.bind_pattern(targets, origin);
                }
                self.push(":");
                self.suite(body, tail)
            }
            If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.line("if ");
                self.expr(condition);
                self.push(":");
                let before = self.foreign.clone();
                let mut origin = self.suite(then_branch, tail);
                let then_names = std::mem::replace(&mut self.foreign, before);
                if let Some(other) = else_branch {
                    self.line("else:");
                    origin |= self.suite(other, tail);
                }
                self.foreign.extend(then_names);
                origin
            }
            While { condition, body } => {
                self.line("while ");
                self.expr(condition);
                self.push(":");
                let before = self.foreign.clone();
                let returns = self.suite(body, false);
                self.foreign.extend(before);
                returns
            }
            Try {
                body,
                handlers,
                finally,
            } => {
                self.line("try:");
                let mut origin = self.suite(body, tail);
                for handler in handlers {
                    self.line("except");
                    if let Some(test) = &handler.selector {
                        self.push(" ");
                        self.expr(test);
                    }
                    if let Some((name, span)) = &handler.binding {
                        self.push(" as ");
                        let start = self.point();
                        self.push(&self.name_at(name, span.start));
                        self.bind(span, start, true, "value");
                    }
                    self.push(":");
                    origin |= self.suite(&handler.body, tail);
                }
                if let Some(body) = finally {
                    self.line("finally:");
                    self.suite(body, false);
                }
                origin
            }
            Assign { target, value } | CompoundAssign { target, value, .. } => {
                self.line("");
                let start = self.point();
                let old = self.expr(target);
                let mut origin = false;
                if let CompoundAssign { op, .. } = &expr.kind {
                    self.push(" ");
                    self.push(operator(*op));
                    origin = old;
                }
                self.push("= ");
                origin |= self.expr(value);
                if let Name(name) = &target.kind
                    && let Some(id) = self.index.local(name, target.span.start)
                {
                    if origin {
                        self.foreign.insert(id);
                        if !old {
                            self.link(
                                "value",
                                &target.span,
                                start,
                                start.1 + self.symbol_label(id).len(),
                            );
                        }
                    } else {
                        self.foreign.remove(&id);
                    }
                }
                false
            }
            Block(items) => self.body(items, tail),
            _ => {
                self.line(if tail { "return " } else { "" });
                self.expr(expr) && tail
            }
        }
    }

    fn pattern(&mut self, pattern: &BindingPattern, targets: &mut Vec<(Span, Point)>) {
        match pattern {
            BindingPattern::Tuple(parts, _) => {
                self.push("(");
                for part in parts {
                    self.pattern(part, targets);
                    self.push(", ");
                }
                self.push(")");
            }
            BindingPattern::Name(name, span)
            | BindingPattern::Rest {
                name,
                name_span: span,
                ..
            } => {
                if matches!(pattern, BindingPattern::Rest { .. }) {
                    self.push("*");
                }
                targets.push((span.clone(), self.point()));
                self.push(&self.name_at(name, span.start));
            }
        }
    }

    fn bind_pattern(&mut self, targets: Vec<(Span, Point)>, origin: bool) {
        for (span, point) in targets {
            if let Some(i) = self.index.identifier(span.start)
                && !self.index.declarations.contains_key(&i)
                && let Some(id) = self.index.local(self.index.token(i), span.start)
            {
                if origin {
                    self.foreign.insert(id);
                    self.link("value", &span, point, point.1 + self.symbol_label(id).len());
                } else {
                    self.foreign.remove(&id);
                }
            } else {
                self.bind(&span, point, origin, "binding");
            }
        }
    }
}
