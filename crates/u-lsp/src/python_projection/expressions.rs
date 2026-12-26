//! Expressions that participate in Python type analysis.
use super::{Projection, Stmt};
use serde_json::Value;
use u_syntax::{
    BinaryOp, CallArg, ComparisonOp, ComprehensionKind, Decorator, Expr, ExprKind, Span, Spread,
    UnaryOp,
};

impl Projection<'_> {
    // U stores decorator paths separately from ordinary expressions.
    // Recover their U token spans so the usual call mapping handles the
    // factory arguments, while Pyright handles the decorator's signature.
    fn decorator(&self, d: &Decorator) -> Option<Expr> {
        let mut names = d.name.split('.');
        let first = names.next()?;
        let mut i = self.index.find(first, &d.span)?;
        if !self.python_name(first, self.index.tokens[i].span.start)
            || names.clone().take(64).count() == 64
        {
            return None;
        }
        let mut value = Expr {
            kind: ExprKind::Name(first.to_owned()),
            span: self.index.tokens[i].span.clone(),
        };
        for name in names {
            if self.index.token(i + 1) != "." || self.index.token(i + 2) != name {
                return None;
            }
            i += 2;
            value = Expr {
                span: value.span.start..self.index.tokens[i].span.end,
                kind: ExprKind::Member {
                    qualified: false,
                    target: Box::new(value),
                    name: name.to_owned(),
                },
            };
        }
        if d.factory {
            value = Expr {
                span: value.span.start..d.span.end,
                kind: ExprKind::Call {
                    callee: Box::new(value),
                    args: d
                        .arguments
                        .iter()
                        .map(|a| CallArg {
                            name: None,
                            spread: None,
                            span: a.span.clone(),
                            value: a.clone(),
                        })
                        .collect(),
                },
            };
        }
        Some(value)
    }

    pub(super) fn decorators(&mut self, decorators: &[Decorator], binding: bool) -> bool {
        if decorators.is_empty() {
            return false;
        }
        let Some(values) = decorators
            .iter()
            .map(|d| self.decorator(d))
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        for value in values {
            if !binding {
                self.line("@");
            }
            self.expr(&value);
            if binding {
                self.push("(");
            }
        }
        true
    }

    pub(super) fn expr(&mut self, expr: &Expr) -> bool {
        let origin = self.value(expr);
        if origin && !self.index.masked_dots.is_empty() {
            let mut i = self.index.first(expr.span.end);
            // Parentheses around a receiver are not part of its U span.
            // Never skip the closing delimiter of a surrounding call.
            let mut first = self.index.first(expr.span.start);
            while self.index.token(i) == ")"
                && first > 0
                && self.index.pairs.get(&i) == Some(&(first - 1))
                && (first < 2 || !self.index.flow.calls.contains_key(&(first - 2)))
            {
                first -= 1;
                i += 1;
            }
            if self.index.masked_dots.binary_search(&i).is_ok() {
                self.token("dot", &self.index.tokens[i].span, ".");
                // A legal placeholder keeps the next statement independent.
                self.push("__u_cursor");
            }
        }
        origin
    }

    fn value(&mut self, expr: &Expr) -> bool {
        use ExprKind::*;
        if let Some(label) = self.inputs.lookup(self.index, expr) {
            let label = label.to_owned();
            self.push(&label);
            return true;
        }
        match &expr.kind {
            Name(name) => {
                let label = self.name_at(name, expr.span.start);
                if self.python_name(name, expr.span.start) {
                    self.token("value", &expr.span, &label);
                    return true;
                }
                self.push(&label);
            }
            Member { target, name, .. } => {
                let origin = self.expr(target);
                let i = self.index.before(expr.span.end);
                if origin
                    && let Some(i) = i
                    && i > 0
                    && self.index.token(i) == name
                    && self.index.token(i - 1) == "."
                {
                    self.token("dot", &self.index.tokens[i - 1].span, ".");
                    self.token("member", &self.index.tokens[i].span, name);
                } else {
                    self.push(".");
                    self.push(name);
                }
                return origin;
            }
            Call { callee, args } => return self.call(expr, callee, args),
            Index { target, index } => {
                let origin = self.expr(target);
                self.push("[");
                if let Tuple(items) = &index.kind
                    && !items.is_empty()
                {
                    for item in items {
                        self.expr(item);
                        self.push(", ");
                    }
                } else {
                    self.expr(index);
                }
                self.push("]");
                return origin;
            }
            Slice { start, stop, step } => {
                if let Some(v) = start {
                    self.expr(v);
                }
                self.push(":");
                if let Some(v) = stop {
                    self.expr(v);
                }
                if let Some(v) = step {
                    self.push(":");
                    self.expr(v);
                }
            }
            Ellipsis => self.push("..."),
            Int(n) => self.push(&n.to_string()),
            Float(n) if n.is_finite() => self.push(&format!("{n:?}")),
            Bool(b) => self.push(if *b { "True" } else { "False" }),
            Str(s) => self.push(&Value::String(s.clone()).to_string()),
            Tuple(items) if items.is_empty() => self.push("None"),
            Tuple(items) | Array(items) => {
                let array = matches!(&expr.kind, Array(_));
                let mut origin = false;
                self.push(if array { "[" } else { "(" });
                for item in items {
                    origin |= self.expr(item);
                    self.push(", ");
                }
                self.push(if array { "]" } else { ")" });
                return origin;
            }
            Dict(items) => {
                self.push("{");
                let mut origin = false;
                for (key, value) in items {
                    self.expr(key);
                    self.push(": ");
                    origin |= self.expr(value);
                    self.push(", ");
                }
                self.push("}");
                return origin;
            }
            Lambda { params, body } => {
                self.push("(lambda ");
                self.params(params, true, false);
                self.push(": ");
                let origin = self.expr(body);
                self.push(")");
                return origin;
            }
            Unary { op, expr } => {
                self.push(match op {
                    UnaryOp::Neg => "(-",
                    UnaryOp::Invert => "(~",
                    UnaryOp::Not => "(not ",
                    _ => "(",
                });
                let origin = self.expr(expr);
                self.push(")");
                return origin;
            }
            Binary { op, left, right } => {
                self.push("(");
                let a = self.expr(left);
                self.push(" ");
                self.push(operator(*op));
                self.push(" ");
                let b = self.expr(right);
                self.push(")");
                return a || b;
            }
            ComparisonChain { first, rest } => {
                self.push("(");
                let mut origin = self.expr(first);
                for (op, right) in rest {
                    self.push(" ");
                    self.push(match op {
                        ComparisonOp::In => "in",
                        ComparisonOp::NotIn => "not in",
                        ComparisonOp::Binary(b) => operator(*b),
                    });
                    self.push(" ");
                    origin |= self.expr(right);
                }
                self.push(")");
                return origin;
            }
            Membership {
                needle,
                container,
                negated,
            } => {
                self.push("(");
                self.expr(needle);
                self.push(if *negated { " not in " } else { " in " });
                self.expr(container);
                self.push(")");
            }
            If {
                condition,
                then_branch,
                else_branch: Some(other),
            } => {
                self.push("(");
                let a = self.expr(then_branch);
                self.push(" if ");
                self.expr(condition);
                self.push(" else ");
                let b = self.expr(other);
                self.push(")");
                return a || b;
            }
            Block(items) if matches!(items.as_slice(), [Stmt::Expr(_)]) => {
                if let Stmt::Expr(e) = &items[0] {
                    return self.expr(e);
                }
            }
            Comprehension {
                kind,
                element,
                clauses,
            } => {
                let (open, close) = match kind {
                    ComprehensionKind::Array => ("[", "]"),
                    ComprehensionKind::Generator => ("(", ")"),
                    ComprehensionKind::Dict(_) => ("{", "}"),
                };
                // The element precedes its bindings in the text. Mark them
                // before projecting the element, using U's exact lexical IDs.
                for clause in clauses {
                    if self.has_origin(&clause.iterable.span) {
                        for (id, s) in self.index.symbols.iter().enumerate() {
                            if clause.binding.span().contains(&s.selection.start) {
                                self.foreign.insert(id);
                            }
                        }
                    }
                }
                self.push(open);
                let mut origin = self.expr(element);
                if let ComprehensionKind::Dict(value) = kind {
                    self.push(": ");
                    origin = self.expr(value);
                }
                for clause in clauses {
                    self.push(" for ");
                    let mut targets = vec![];
                    self.pattern(&clause.binding, &mut targets);
                    self.push(" in ");
                    let items = self.expr(&clause.iterable);
                    self.bind_pattern(targets, items);
                    for filter in &clause.filters {
                        self.push(" if ");
                        self.expr(filter);
                    }
                }
                self.push(close);
                return origin;
            }
            Interpolated(parts) => {
                self.push("''.join([");
                for part in parts {
                    if let u_syntax::StringPart::Field { expr, .. } = part {
                        self.push("str(");
                        self.expr(expr);
                        self.push("), ");
                    }
                }
                self.push("])");
            }
            Raise(value) => {
                self.push("raise");
                if let Some(v) = value {
                    self.push(" ");
                    self.expr(v);
                }
            }
            Break => self.push("break"),
            Continue => self.push("continue"),
            _ => self.push("__u_unknown"),
        }
        false
    }

    fn has_origin(&self, span: &Span) -> bool {
        self.index.tokens[self.index.first(span.start)..]
            .iter()
            .take_while(|t| t.span.start < span.end)
            .any(|t| self.python_name(&t.text, t.span.start))
    }

    // A lambda passed to a typed Python callable receives a contextual
    // type from Pyright. Expose the exact U parameters in its body too.
    pub(super) fn callback(&mut self, value: &Expr) {
        if let ExprKind::Lambda { params, .. } = &value.kind {
            for p in params {
                if let Some(i) = self.index.find(&p.name, &p.span)
                    && let Some(&id) = self.index.declarations.get(&i)
                {
                    self.foreign.insert(id);
                }
            }
        }
    }

    fn call(&mut self, expr: &Expr, callee: &Expr, args: &[CallArg]) -> bool {
        if let Some(origin) = self.adapter(expr, callee, args) {
            return origin;
        }
        let start = self.point();
        // Instances of a U class cross the runtime bridge through Python's
        // object protocols. Their U class is not a nominal Python type.
        let derived = if let ExprKind::Name(name) = &callee.kind
            && let Some(id) = self.index.local(name, callee.span.start)
            && self.index.symbols[id].kind == crate::analysis::SymbolKind::Class
        {
            self.push("__u_unknown");
            false
        } else {
            self.expr(callee)
        };
        // U still owns the signature and diagnostics of a U function even
        // when its result carries a Python object into the next expression.
        let origin = derived
            && self.inputs.lookup(self.index, callee).is_none()
            && !matches!(&callee.kind, ExprKind::Name(n)
                if self.index.local(n, callee.span.start)
                    .is_some_and(|id| self.index.symbols[id].kind == crate::analysis::SymbolKind::Function));
        if origin
            || (args
                .iter()
                .any(|a| matches!(a.value.kind, ExprKind::Lambda { .. }))
                && self.forwards_items(callee)
                && args.iter().any(|a| self.has_origin(&a.value.span)))
        {
            for arg in args {
                self.callback(&arg.value);
            }
        }
        let forwarded = self.arguments(expr, callee, args, origin);
        // Never underline a missing argument when U supplied the closing
        // parenthesis itself to make an unfinished expression parseable.
        if origin
            && self
                .doc
                .text
                .as_bytes()
                .get(expr.span.end.saturating_sub(1))
                == Some(&b')')
        {
            self.link("call", &expr.span, start, self.col);
        }
        derived || forwarded && self.forwards_items(callee)
    }

    pub(super) fn arguments(
        &mut self,
        expr: &Expr,
        callee: &Expr,
        args: &[CallArg],
        origin: bool,
    ) -> bool {
        self.push("(");
        let mut forwarded = false;
        let open = self.index.find("(", &(callee.span.end..expr.span.end));
        let mut slot = open.map_or(callee.span.end, |i| self.index.tokens[i].span.end);
        for (n, arg) in args.iter().enumerate() {
            if n > 0 {
                self.push(", ");
            }
            let point = self.point();
            let comma = self
                .index
                .find(",", &(arg.span.end..expr.span.end))
                .filter(|&i| {
                    self.index.tokens[i].span.start
                        < args.get(n + 1).map_or(expr.span.end, |a| a.span.start)
                });
            let end = comma.map_or(expr.span.end.saturating_sub(1), |i| {
                self.index.tokens[i].span.start
            });
            if origin {
                self.link("slot", &(slot..end.max(slot)), point, self.col);
            }
            slot = end + 1;
            if let Some(spread) = arg.spread {
                self.push(if spread == Spread::Positional {
                    "*"
                } else {
                    "**"
                });
            }
            if let Some(name) = &arg.name {
                if !u_project::python_export::ident(name) {
                    self.push(&format!("_u_local_0_{name}"));
                } else if origin && let Some(i) = self.index.find(name, &arg.span) {
                    self.token("keyword", &self.index.tokens[i].span, name);
                } else {
                    self.push(name);
                }
                self.push("=");
            }
            let value = self.point();
            forwarded |= self.expr(&arg.value);
            if origin {
                self.link("argument", &arg.value.span, value, self.col);
            }
        }
        if origin && slot < expr.span.end {
            if !args.is_empty() {
                self.push(", ");
            }
            self.link("slot", &(slot..expr.span.end - 1), self.point(), self.col);
        }
        self.push(")");
        forwarded
    }
}

pub(super) fn operator(op: BinaryOp) -> &'static str {
    use BinaryOp::*;
    match op {
        Add => "+",
        Sub => "-",
        Mul => "*",
        MatMul => "@",
        Pow => "**",
        Div => "/",
        FloorDiv => "//",
        BitAnd => "&",
        BitOr => "|",
        BitXor => "^",
        Shl => "<<",
        Shr => ">>",
        Rem => "%",
        Eq => "==",
        Ne => "!=",
        Lt => "<",
        Le => "<=",
        Gt => ">",
        Ge => ">=",
        And => "and",
        Or => "or",
    }
}
