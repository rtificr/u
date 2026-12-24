use crate::{Expr, ExprKind, Program, Stmt};

/// All statements in source order, including those nested in expression
/// blocks. Module discovery must inspect those imports without running U.
pub fn statements(program: &Program) -> Vec<&Stmt> {
    let mut output = Vec::new();
    visit_items(&program.items, &mut output);
    output
}

pub(super) fn decorators(stmt: &Stmt) -> &[crate::Decorator] {
    match stmt {
        Stmt::Let { decorators, .. }
        | Stmt::Def { decorators, .. }
        | Stmt::Class { decorators, .. }
        | Stmt::Mod { decorators, .. }
        | Stmt::ExternC { decorators, .. }
        | Stmt::Enum { decorators, .. }
        | Stmt::Interface { decorators, .. }
        | Stmt::Impl { decorators, .. }
        | Stmt::Use { decorators, .. } => decorators.as_slice(),
        Stmt::Return { .. }
        | Stmt::Yield { .. }
        | Stmt::Expr(_)
        | Stmt::Unpack { .. }
        | Stmt::UnpackAssign { .. } => &[],
    }
}

fn visit_items<'a>(items: &'a [Stmt], output: &mut Vec<&'a Stmt>) {
    for stmt in items {
        output.push(stmt);
        for decorator in decorators(stmt) {
            for arg in &decorator.arguments {
                visit_expr(arg, output);
            }
        }
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Yield {
                value: Some(value), ..
            }
            | Stmt::Unpack { value, .. }
            | Stmt::UnpackAssign { value, .. }
            | Stmt::Expr(value) => visit_expr(value, output),
            Stmt::Def { params, body, .. } => {
                for value in params.iter().filter_map(|param| param.default.as_deref()) {
                    visit_expr(value, output);
                }
                visit_expr(body, output);
            }
            Stmt::Class { body, .. } | Stmt::Enum { methods: body, .. } => {
                visit_items(body, output)
            }
            Stmt::Impl { body, callable, .. } => {
                visit_items(body, output);
                if let Some(callable) = callable {
                    for value in callable
                        .params
                        .iter()
                        .filter_map(|param| param.default.as_deref())
                    {
                        visit_expr(value, output);
                    }
                    visit_expr(&callable.body, output);
                }
            }
            Stmt::Return { value: None, .. }
            | Stmt::Yield { value: None, .. }
            | Stmt::Use { .. }
            | Stmt::Mod { .. }
            | Stmt::Interface { .. }
            | Stmt::ExternC { .. } => {}
        }
    }
}

fn visit_expr<'a>(expr: &'a Expr, output: &mut Vec<&'a Stmt>) {
    if let ExprKind::Block(items) | ExprKind::GeneratorBody(items) = &expr.kind {
        visit_items(items, output);
    } else {
        child_expressions(expr, |child| visit_expr(child, output));
    }
}

/// Direct expression children in source order. Blocks own statements,
/// which each visitor handles under the appropriate lexical context.
pub(super) fn child_expressions<'a>(expr: &'a Expr, mut visit: impl FnMut(&'a Expr)) {
    match &expr.kind {
        ExprKind::Interpolated(parts) => {
            for part in parts {
                if let crate::StringPart::Field { expr, .. } = part {
                    visit(expr);
                }
            }
        }
        ExprKind::Raise(value) => {
            if let Some(value) = value {
                visit(value);
            }
        }
        ExprKind::Try {
            body,
            handlers,
            finally,
        } => {
            visit(body);
            for clause in handlers {
                if let Some(selector) = &clause.selector {
                    visit(selector);
                }
                visit(&clause.body);
            }
            if let Some(exit) = finally {
                visit(exit);
            }
        }
        ExprKind::Slice { start, stop, step } => {
            for bound in [start, stop, step].into_iter().flatten() {
                visit(bound);
            }
        }
        ExprKind::Block(_) | ExprKind::GeneratorBody(_) => {}
        ExprKind::Lambda { params, body } => {
            for value in params.iter().filter_map(|param| param.default.as_deref()) {
                visit(value);
            }
            visit(body);
        }
        ExprKind::Member { target: body, .. }
        | ExprKind::Unary { expr: body, .. }
        | ExprKind::Update { target: body, .. } => visit(body),
        ExprKind::Array(items) | ExprKind::Tuple(items) => {
            for item in items {
                visit(item);
            }
        }
        ExprKind::Dict(entries) => {
            for (key, value) in entries {
                visit(key);
                visit(value);
            }
        }
        ExprKind::Call { callee, args } => {
            visit(callee);
            for arg in args {
                visit(&arg.value);
            }
        }
        ExprKind::Comprehension {
            kind,
            element,
            clauses,
        } => {
            if let crate::ComprehensionKind::Dict(key) = kind {
                visit(key);
            }
            visit(element);
            for clause in clauses {
                visit(&clause.iterable);
                for filter in &clause.filters {
                    visit(filter);
                }
            }
        }
        ExprKind::ComparisonChain { first, rest } => {
            visit(first);
            for (_, operand) in rest {
                visit(operand);
            }
        }
        ExprKind::Binary { left, right, .. }
        | ExprKind::Membership {
            needle: left,
            container: right,
            ..
        }
        | ExprKind::CompoundAssign {
            target: left,
            value: right,
            ..
        }
        | ExprKind::With {
            manager: left,
            body: right,
            ..
        }
        | ExprKind::Index {
            target: left,
            index: right,
        }
        | ExprKind::Assign {
            target: left,
            value: right,
        }
        | ExprKind::While {
            condition: left,
            body: right,
        }
        | ExprKind::For {
            iterable: left,
            body: right,
            ..
        } => {
            visit(left);
            visit(right);
        }
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            visit(condition);
            visit(then_branch);
            if let Some(branch) = else_branch {
                visit(branch);
            }
        }
        ExprKind::Match { value, arms } => {
            visit(value);
            for arm in arms {
                visit(&arm.body);
            }
        }
        ExprKind::Ellipsis
        | ExprKind::Break
        | ExprKind::Continue
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Name(_) => {}
    }
}
