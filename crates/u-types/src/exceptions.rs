//! A handler introduces a scoped dynamic value and a lexical rethrow target.
//! The body and each handler contribute values. Cleanup discards its tail.
use super::*;
use u_syntax::{BinaryOp, BindingPattern, ExceptClause, Expr, ExprKind, Stmt, UnaryOp};

/// Control paths with no escaping errors. If any path may raise, the
/// manager could suppress the error and execution could resume after it.
enum SafeFlow {
    MayContinue,
    Exits,
}

impl Checker<'_> {
    pub(super) fn try_expression(
        &mut self,
        body: &Expr,
        handlers: &[ExceptClause],
        finally: Option<&Expr>,
        expected: Option<&Type>,
    ) -> Binding {
        // Track lambda return sites separately while the outcome can still
        // be replaced by an unconditional transfer from the finally block.
        let prior = finally.and_then(|_| self.take_lambda_returns());
        let mut result = self.expression_expected(body, expected);
        let mut reachable = true;
        for handler in handlers {
            if let Some(selector) = &handler.selector {
                let ty = self.reachable_returns(reachable, |this| this.expr(selector));
                // A failing selector escapes this try, bypassing its own
                // handler and every later one. The finally block still runs.
                reachable &= ty != Type::Never;
                if !self.valid_selector(&ty, true) {
                    self.error(&selector.span, format!("except requires a foreign exception class or a flat tuple of classes, found {ty}"));
                }
            }
            let caught = self.reachable_returns(reachable, |this| {
                this.scoped(|this| {
                    if let Some((name, span)) = &handler.binding {
                        if !this.bootstrap {
                            this.expr_types.push((span.clone(), Type::Any));
                        }
                        this.bind(name, Binding::new(Type::Any).with_const(false), span);
                    }
                    this.handler_depth += 1;
                    let value = this.expression_expected(&handler.body, expected);
                    this.handler_depth -= 1;
                    value
                })
            });
            if reachable {
                result = result.join(caught);
            }
        }
        if let Some(cleanup) = finally {
            let pending = self.take_lambda_returns();
            let exits = self.expr(cleanup) == Type::Never;
            if let (Some(prior), Some(pending), Some(Returns::Lambda { inferred, .. })) =
                (prior, pending, self.returns.last_mut())
            {
                let cleanup_returns = std::mem::replace(inferred, Type::Never);
                let surviving = if exits { prior } else { prior.join(pending) };
                *inferred = surviving.join(cleanup_returns);
            }
            if exits {
                return Binding::new(Type::Never);
            }
        }
        result.with_const(true)
    }

    fn take_lambda_returns(&mut self) -> Option<Type> {
        let Returns::Lambda { inferred, .. } = self.returns.last_mut()? else {
            return None;
        };
        Some(std::mem::replace(inferred, Type::Never))
    }

    /// Keep checking skipped code for diagnostics, including explicit
    /// return contracts. Its transfers do not contribute to lambda inference.
    pub(super) fn reachable_returns<T>(
        &mut self,
        reachable: bool,
        check: impl FnOnce(&mut Self) -> T,
    ) -> T {
        if reachable {
            return check(self);
        }
        let prior = self.take_lambda_returns();
        let result = check(self);
        if let (Some(prior), Some(Returns::Lambda { inferred, .. })) =
            (prior, self.returns.last_mut())
        {
            *inferred = prior;
        }
        result
    }

    /// A manager can suppress an exception from destructuring or evaluating
    /// the body, but cannot suppress a return, break or continue. A bare
    /// Never conflates these cases. Preserve it only for a known transfer
    /// with no fallible operation between entry and that transfer.
    pub(super) fn managed_body(&mut self, binding: Option<&BindingPattern>, body: &Expr) -> Type {
        self.scoped(|this| {
            if let Some(binding) = binding {
                this.bind_pattern(binding, Binding::new(Type::Any), false, None);
            }
            if this.expr(body) == Type::Never
                && !matches!(binding, Some(BindingPattern::Tuple(..)))
                && matches!(this.safe_flow(body, &|_| false), Some(SafeFlow::Exits))
            {
                Type::Never
            } else {
                Type::Unit
            }
        })
    }

    // Only inspect a diverging body. Its checked scopes are already gone.
    // Track simple locals so a shadowed bool can't certify a dynamic guard.
    fn safe_flow(&self, body: &Expr, local: &dyn Fn(&str) -> bool) -> Option<SafeFlow> {
        use SafeFlow::*;
        match &body.kind {
            ExprKind::Break | ExprKind::Continue => Some(Exits),
            ExprKind::Block(statements) => {
                let mut names = HashSet::new();
                for statement in statements {
                    let in_scope = |name: &str| names.contains(name) || local(name);
                    match statement {
                        Stmt::Return { value, .. } => {
                            if let Some(value) = value {
                                self.safe_flow(value, &in_scope)?;
                            }
                            return Some(Exits);
                        }
                        Stmt::Let {
                            name,
                            value,
                            annotation: None,
                            decorators,
                            ..
                        } if decorators.is_empty() => {
                            if matches!(self.safe_flow(value, &in_scope)?, Exits) {
                                return Some(Exits);
                            }
                            names.insert(name.as_str());
                        }
                        Stmt::Expr(value) => {
                            if matches!(self.safe_flow(value, &in_scope)?, Exits) {
                                return Some(Exits);
                            }
                        }
                        _ => return None,
                    }
                }
                Some(MayContinue)
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let yes = || self.safe_flow(then_branch, local);
                let no = || {
                    else_branch
                        .as_deref()
                        .map_or(Some(MayContinue), |branch| self.safe_flow(branch, local))
                };
                match &condition.kind {
                    ExprKind::Bool(true) => yes(),
                    ExprKind::Bool(false) => no(),
                    ExprKind::Name(name)
                        if !local(name)
                            && self.value(name).is_some_and(|value| value.ty == Type::Bool) =>
                    {
                        match (yes()?, no()?) {
                            (Exits, Exits) => Some(Exits),
                            _ => Some(MayContinue),
                        }
                    }
                    _ => None,
                }
            }
            // An unconditional cleanup transfer replaces even a pending error.
            ExprKind::Try { body, finally, .. } => {
                if let Some(cleanup) = finally
                    && matches!(self.safe_flow(cleanup, local)?, Exits)
                {
                    return Some(Exits);
                }
                // If the body can't fail, no handler is entered.
                self.safe_flow(body, local)
            }
            ExprKind::Bool(_) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) => {
                Some(MayContinue)
            }
            ExprKind::Name(name) if local(name) || self.value(name).is_some() => Some(MayContinue),
            ExprKind::Array(items) | ExprKind::Tuple(items) => {
                for item in items {
                    if matches!(self.safe_flow(item, local)?, Exits) {
                        return Some(Exits);
                    }
                }
                Some(MayContinue)
            }
            ExprKind::Unary {
                op: UnaryOp::Neg,
                expr,
            } => match expr.kind {
                ExprKind::Int(n) if n != i64::MIN => Some(MayContinue),
                ExprKind::Float(_) => Some(MayContinue),
                _ => None,
            },
            ExprKind::Binary { left, op, .. }
                if Self::literal_short_circuit(left, *op) == Some(true) =>
            {
                Some(MayContinue)
            }
            _ => None,
        }
    }

    pub(super) fn literal_short_circuit(left: &Expr, op: BinaryOp) -> Option<bool> {
        match (&left.kind, op) {
            (ExprKind::Bool(b), BinaryOp::And) => Some(!*b),
            (ExprKind::Bool(b), BinaryOp::Or) => Some(*b),
            _ => None,
        }
    }

    fn valid_selector(&self, ty: &Type, tuple: bool) -> bool {
        match ty {
            Type::Any | Type::Never => true,
            Type::Object(id) => self.shapes.get(id).is_some_and(|shape| shape.foreign),
            Type::Tuple(items) if tuple => {
                items.iter().all(|item| self.valid_selector(item, false))
            }
            Type::Union(items) => items.iter().all(|item| self.valid_selector(item, tuple)),
            _ => false,
        }
    }

    fn valid_exception(&self, ty: &Type) -> bool {
        if let Type::Union(items) = ty {
            return items.iter().all(|item| self.valid_exception(item));
        }
        matches!(ty, Type::Str) || self.foreign_instance(ty) || self.valid_selector(ty, false)
    }

    pub(super) fn check_raise(&mut self, value: Option<&Expr>, span: &Span) {
        if let Some(value) = value {
            let ty = self.expr(value);
            if !self.valid_exception(&ty) {
                self.error(
                    &value.span,
                    format!("raise requires a string or foreign exception, found {ty}"),
                );
            }
        } else if self.handler_depth == 0 {
            self.error(span, "bare raise used outside an except handler");
        }
    }
}
