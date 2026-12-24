//! Suspension checks shared by the type checker and unchecked embeddings.
use crate::{Expr, ExprKind, Param, Span, Stmt, walk};

#[derive(Clone, Copy, PartialEq)]
enum Site {
    Statement,
    Operand,
    Protected,
    Nested,
}

impl Site {
    fn operand(self) -> Self {
        if self == Self::Statement {
            Self::Operand
        } else {
            self
        }
    }
}

enum Node<'a> {
    Root(&'a Expr),
    Items(&'a [Stmt]),
    Expr(&'a Expr),
}

type Work<'a> = Vec<(Site, Node<'a>)>;

fn nested<'a>(params: &'a [Param], body: &'a Expr, work: &mut Work<'a>) {
    // A nested generator is a separate compilation unit. An ordinary
    // function or lambda can return values but must never suspend.
    if !matches!(body.kind, ExprKind::GeneratorBody(_)) {
        work.push((Site::Nested, Node::Expr(body)));
    }
    for param in params.iter().rev() {
        if let Some(value) = &param.default {
            work.push((Site::Nested, Node::Expr(value)));
        }
    }
}

/// Validate a marked function body before execution. Only discarded
/// control-flow statements can be suspended. In particular, a block in
/// an operand cannot suspend even if it contains standalone statements.
pub fn validate_generator_body(body: &Expr) -> Result<(), (Span, String)> {
    generator_body_errors(body).next().map_or(Ok(()), Err)
}

/// Report each invalid suspension or return in source order. Nested generator
/// declarations have their own bodies. Checking stops when the consumer
/// reaches its diagnostic limit, including the first error for execution.
pub fn generator_body_errors(body: &Expr) -> impl Iterator<Item = (Span, String)> + '_ {
    let mut work = vec![(Site::Statement, Node::Root(body))];
    std::iter::from_fn(move || visit_until_error(&mut work).err())
}

// Resume from the explicit stack after each error. Hand-built ASTs can
// exceed the parser depth limit and must not recurse on the host.
fn visit_until_error(work: &mut Work<'_>) -> Result<(), (Span, String)> {
    while let Some((site, node)) = work.pop() {
        match node {
            Node::Root(body) => {
                let ExprKind::GeneratorBody(items) = &body.kind else {
                    return Err((
                        body.span.clone(),
                        "expected a generator function body".into(),
                    ));
                };
                work.push((site, Node::Items(items)));
            }
            Node::Items(items) => {
                let Some((stmt, rest)) = items.split_first() else {
                    continue;
                };
                if !rest.is_empty() {
                    work.push((site, Node::Items(rest)));
                }
                statement(stmt, site, work)?;
                for decorator in walk::decorators(stmt).iter().rev() {
                    for arg in decorator.arguments.iter().rev() {
                        work.push((site.operand(), Node::Expr(arg)));
                    }
                }
            }
            Node::Expr(expr) => expression(expr, site, work)?,
        }
    }
    Ok(())
}

fn statement<'a>(stmt: &'a Stmt, site: Site, work: &mut Work<'a>) -> Result<(), (Span, String)> {
    match stmt {
        Stmt::Yield {
            value,
            delegated,
            span,
        } => {
            if let Some(value) = value {
                work.push((site.operand(), Node::Expr(value)));
            }
            let error = match site {
                Site::Operand => "cannot yield inside an expression or comprehension",
                Site::Protected => "cannot yield inside try, except, finally or with",
                Site::Nested => "only a generator function can yield",
                Site::Statement if *delegated && value.is_none() => {
                    "yield from requires an iterable"
                }
                Site::Statement => return Ok(()),
            };
            return Err((span.clone(), error.into()));
        }
        Stmt::Return {
            value: Some(value),
            span,
        } => {
            work.push((site.operand(), Node::Expr(value)));
            if site != Site::Nested {
                return Err((
                    span.clone(),
                    "a generator cannot return a value. Use a bare `return`".into(),
                ));
            }
        }
        Stmt::Let { value, .. } | Stmt::Unpack { value, .. } | Stmt::UnpackAssign { value, .. } => {
            work.push((site.operand(), Node::Expr(value)))
        }
        Stmt::Expr(expr) => work.push((site, Node::Expr(expr))),
        Stmt::Def { params, body, .. } => nested(params, body, work),
        Stmt::Class { body, .. } | Stmt::Enum { methods: body, .. } => {
            work.push((Site::Nested, Node::Items(body)));
        }
        Stmt::Impl { body, callable, .. } => {
            if let Some(callable) = callable {
                nested(&callable.params, &callable.body, work);
            }
            work.push((Site::Nested, Node::Items(body)));
        }
        Stmt::Return { value: None, .. }
        | Stmt::Use { .. }
        | Stmt::Mod { .. }
        | Stmt::Interface { .. }
        | Stmt::ExternC { .. } => {}
    }
    Ok(())
}

fn expression<'a>(expr: &'a Expr, site: Site, work: &mut Work<'a>) -> Result<(), (Span, String)> {
    match &expr.kind {
        ExprKind::GeneratorBody(_) => {
            return Err((
                expr.span.clone(),
                "generator body requires a function declaration".into(),
            ));
        }
        ExprKind::Block(items) => work.push((site, Node::Items(items))),
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            if let Some(other) = else_branch {
                work.push((site, Node::Expr(other)));
            }
            work.push((site, Node::Expr(then_branch)));
            work.push((site.operand(), Node::Expr(condition)));
        }
        ExprKind::While { condition, body }
        | ExprKind::For {
            iterable: condition,
            body,
            ..
        } => {
            work.push((site, Node::Expr(body)));
            work.push((site.operand(), Node::Expr(condition)));
        }
        ExprKind::Match { value, arms } => {
            for arm in arms.iter().rev() {
                work.push((site, Node::Expr(&arm.body)));
            }
            work.push((site.operand(), Node::Expr(value)));
        }
        _ => {
            let site = match (&expr.kind, site) {
                (_, Site::Nested) | (ExprKind::Lambda { .. }, _) => Site::Nested,
                (ExprKind::Try { .. } | ExprKind::With { .. }, _) => Site::Protected,
                _ => site.operand(),
            };
            let start = work.len();
            walk::child_expressions(expr, |child| work.push((site, Node::Expr(child))));
            work[start..].reverse();
        }
    }
    Ok(())
}
