//! Map annotations using the U type grammar.
use super::Projection;
use u_syntax::{Param, ParameterKind, TypeExpr, TypeExprKind};

// A U result such as (any, any) promises the shape but leaves each value
// open. An explicit tuple[Any, Any] would stop Pyright at the tuple and
// discard the concrete Python results inferred from its return statement.
fn open_result(tree: &TypeExpr) -> bool {
    match &tree.kind {
        TypeExprKind::Ref(inner) | TypeExprKind::Array(inner) => open_result(inner),
        TypeExprKind::Tuple(items) => !items.is_empty() && items.iter().all(open_result),
        TypeExprKind::Named(name, items) => {
            name == "any"
                || (matches!(name.as_str(), "Array" | "Dict" | "dict")
                    && !items.is_empty()
                    && items.iter().all(open_result))
        }
        TypeExprKind::Function(..) => false,
    }
}

impl Projection<'_> {
    pub(super) fn params(&mut self, params: &[Param], lambda: bool, method: bool) {
        let mut star = false;
        for (i, param) in params.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            match param.kind {
                ParameterKind::VarPositional => {
                    star = true;
                    self.push("*");
                }
                ParameterKind::VarKeyword => self.push("**"),
                ParameterKind::KeywordOnly if !star => {
                    star = true;
                    self.push("*, ");
                }
                _ => {}
            }
            let point = self.point();
            let name = self.index.find(&param.name, &param.span).map_or_else(
                || param.name.clone(),
                |i| self.name_at(&param.name, self.index.tokens[i].span.start),
            );
            self.push(&name);
            let mapped = if lambda {
                self.index
                    .find(&param.name, &param.span)
                    .and_then(|i| self.index.declarations.get(&i))
                    .is_some_and(|id| self.foreign.contains(id))
            } else {
                method && i == 0 || self.annotation(&param.annotation, param.span.end)
            };
            if mapped && let Some(token) = self.index.find(&param.name, &param.span) {
                self.bind(&self.index.tokens[token].span, point, true, "value");
            }
            if let Some(value) = &param.default {
                self.push("=");
                self.expr(value);
            }
            if param.kind == ParameterKind::PositionalOnly
                && params
                    .get(i + 1)
                    .is_none_or(|p| p.kind != ParameterKind::PositionalOnly)
            {
                self.push(", /");
            }
        }
    }

    // Read the existing U syntax tree including exact token spans. A type
    // that the bridge cannot represent is omitted as a whole, so it cannot
    // accidentally force a type on the caller.
    pub(super) fn annotation(&mut self, ty: &str, name_end: usize) -> bool {
        let i = self
            .annotations
            .partition_point(|t| t.span.start < name_end);
        self.write_annotation(ty, i, ": ")
    }

    pub(super) fn result(&mut self, ty: &str, body_start: usize) -> bool {
        let i = self
            .annotations
            .partition_point(|t| t.span.start < body_start);
        i > 0 && !open_result(&self.annotations[i - 1]) && self.write_annotation(ty, i - 1, " -> ")
    }

    fn write_annotation(&mut self, ty: &str, i: usize, separator: &str) -> bool {
        if matches!(ty, "" | "any" | "()") {
            return false;
        }
        let Some(tree) = self.annotations.get(i).filter(|t| t.to_string() == ty) else {
            return false;
        };
        let len = self.lines.last().unwrap().len();
        let col = self.col;
        let links = self.links.len();
        self.push(separator);
        if let Some(origin) = self.write_type(tree) {
            return origin;
        }
        self.lines.last_mut().unwrap().truncate(len);
        self.col = col;
        self.links.truncate(links);
        false
    }

    fn types(&mut self, items: &[TypeExpr]) -> Option<bool> {
        let mut origin = false;
        self.push("[");
        for (i, item) in items.iter().enumerate() {
            if i != 0 {
                self.push(", ");
            }
            origin |= self.write_type(item)?;
        }
        self.push("]");
        Some(origin)
    }

    fn write_type(&mut self, tree: &TypeExpr) -> Option<bool> {
        match &tree.kind {
            TypeExprKind::Ref(inner) => self.write_type(inner),
            TypeExprKind::Array(inner) => {
                self.push("list");
                self.types(std::slice::from_ref(inner.as_ref()))
            }
            TypeExprKind::Tuple(items) if items.is_empty() => {
                self.push("None");
                Some(false)
            }
            TypeExprKind::Tuple(items) => {
                self.push("tuple");
                self.types(items)
            }
            TypeExprKind::Function(args, result) => {
                self.push("_u_Callable[");
                let origin = self.types(args)?;
                self.push(", ");
                let result = self.write_type(result)?;
                self.push("]");
                Some(origin || result)
            }
            TypeExprKind::Named(name, args) => {
                let mut origin = false;
                match name.as_str() {
                    "int" | "bool" | "float" | "str" | "dict" => self.push(name),
                    "Array" => self.push("list"),
                    "Dict" => self.push("dict"),
                    "any" => self.push("__u_Any"),
                    _ => {
                        let mut parts = name.split('.');
                        let root = parts.next()?;
                        if !self.python_name(root, tree.span.start) {
                            return None;
                        }
                        origin = true;
                        let mut i = self.index.first(tree.span.start);
                        if self.index.token(i) != root {
                            return None;
                        }
                        let label = self.name_at(root, tree.span.start);
                        self.token("value", &self.index.tokens[i].span, &label);
                        for part in parts {
                            if self.index.token(i + 1) != "." || self.index.token(i + 2) != part {
                                return None;
                            }
                            self.token("typeDot", &self.index.tokens[i + 1].span, ".");
                            self.token("type", &self.index.tokens[i + 2].span, part);
                            i += 2;
                        }
                    }
                }
                if !args.is_empty() {
                    origin |= self.types(args)?;
                }
                Some(origin)
            }
        }
    }
}
