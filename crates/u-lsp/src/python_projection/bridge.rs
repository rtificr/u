//! Describe the U bridge operations that preserve a Python value. Let
//! Pyright resolve the actual attribute, index, protocol or generic call.
//! Keep the U declaration responsible for the bridge's own call signature.
use super::{Point, Projection};
use u_syntax::{CallArg, Expr, ExprKind};

impl Projection<'_> {
    fn prelude(&self, name: &str, callee: &Expr) -> bool {
        self.server
            .by_name(self.uri, name, callee.span.start)
            .is_some_and(|id| id.0 == "u://stdlib/core/prelude.u")
    }

    pub(super) fn forwards_items(&self, callee: &Expr) -> bool {
        let ExprKind::Name(name) = &callee.kind else {
            return false;
        };
        if let Some(id) = self.index.local(name, callee.span.start) {
            let symbol = &self.index.symbols[id];
            return symbol.kind == crate::analysis::SymbolKind::Function
                && symbol.ty.as_ref().is_some_and(|ty| {
                    ty == "any"
                        || self
                            .index
                            .flow
                            .generics
                            .get(&id)
                            .is_some_and(|g| g.contains(ty))
                });
        }
        matches!(
            name.as_str(),
            "enumerate"
                | "filter"
                | "iter"
                | "map"
                | "max"
                | "min"
                | "next"
                | "reversed"
                | "sorted"
                | "sum"
                | "zip"
        ) && self.prelude(name, callee)
    }

    pub(super) fn adapter(&mut self, expr: &Expr, callee: &Expr, args: &[CallArg]) -> Option<bool> {
        if let ExprKind::Name(name) = &callee.kind
            && name == "collect"
            && self.prelude(name, callee)
        {
            self.push("_u_builtins.list");
            return Some(self.arguments(expr, callee, args, false));
        }
        let row = self.inline_imports?;
        let ExprKind::Member { target, name, .. } = &callee.kind else {
            return None;
        };
        let ExprKind::Name(alias) = &target.kind else {
            return None;
        };
        let id = self.server.by_name(self.uri, alias, target.span.start)?;
        if self.server.module_of(&id)?.as_str() != "u://stdlib/python/python.ui" {
            return None;
        }
        let label = u_syntax::contracts::canonical_name("python", name);
        let [first, rest @ ..] = args else {
            return None;
        };
        if first.spread.is_some() {
            return None;
        }
        if label == "importModule" && first.name.as_deref().is_none_or(|n| n == "name") {
            // Accept only literal module names already understood by the U
            // index. This never grants permission to inspect or run them.
            let (path, span) = self.index.python_import(expr)?;
            let module = path.join(".");
            if !u_project::python_inspect::valid_module(&module)
                || !path
                    .iter()
                    .all(|part| u_project::python_export::ident(part))
            {
                return None;
            }
            let line = &mut self.lines[row];
            line.push_str(if line.trim().is_empty() {
                "import "
            } else {
                ", "
            });
            let start = line.len();
            let alias = format!("_u_module_{row}_{start}");
            line.push_str(&module);
            line.push_str(" as ");
            line.push_str(&alias);
            self.link("import", &span, Point(row, start), start + module.len());
            self.push(&alias);
            return Some(true);
        }
        if label == "callRaw" && first.name.is_none() {
            self.push("(");
            let origin = self.expr(&first.value);
            self.push(")");
            self.arguments(expr, callee, rest, false);
            return Some(origin);
        }
        if args.iter().any(|a| a.name.is_some() || a.spread.is_some()) {
            return None;
        }
        match (label, rest) {
            ("keep" | "convert" | "asFunction" | "callbackRaw" | "contextRaw", []) => {
                self.push("(");
                let origin = self.expr(&first.value);
                self.push(")");
                Some(origin)
            }
            ("get" | "getRaw", [arg]) => {
                let ExprKind::Str(field) = &arg.value.kind else {
                    return None;
                };
                if !u_project::python_export::ident(field) {
                    return None;
                }
                self.push("(");
                let origin = self.expr(&first.value);
                self.push(").");
                let span = &arg.value.span;
                if origin
                    && span.len() == field.len() + 2
                    && self.doc.text.get(span.start + 1..span.end - 1) == Some(field)
                {
                    self.token("attribute", &(span.start + 1..span.end - 1), field);
                } else {
                    self.push(field);
                }
                Some(origin)
            }
            ("item" | "itemRaw", [index]) => {
                self.push("(");
                let origin = self.expr(&first.value);
                self.push(")[");
                self.expr(&index.value);
                self.push("]");
                Some(origin)
            }
            ("matMul", [right]) => {
                self.push("(");
                let left = self.expr(&first.value);
                self.push(" @ ");
                let right = self.expr(&right.value);
                self.push(")");
                Some(left || right)
            }
            ("invoke" | "invokeRaw", [pos, keywords]) => {
                self.push("(");
                let origin = self.expr(&first.value);
                self.push(")(*");
                self.expr(&pos.value);
                self.push(", **");
                self.expr(&keywords.value);
                self.push(")");
                Some(origin)
            }
            ("withContext", [body]) => {
                self.push("(");
                self.callback(&body.value);
                let origin = self.expr(&body.value);
                self.push(")((");
                let context = self.expr(&first.value);
                self.push(").__enter__())");
                Some(origin || context)
            }
            (
                "iterRaw" | "iter" | "list" | "tuple" | "set" | "dict" | "next" | "type" | "bytes"
                | "isInstance",
                _,
            ) => {
                self.push("_u_builtins.");
                self.push(match label {
                    "iterRaw" => "iter",
                    "isInstance" => "isinstance",
                    _ => label,
                });
                let origin = self.arguments(expr, callee, args, false);
                Some(origin && label != "isInstance")
            }
            _ => None,
        }
    }
}
