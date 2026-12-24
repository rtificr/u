//! Pure scalar expressions in row filters, mapped values and assignments.
//! Only checked inputs and captures persist between operands. Each branch
//! evaluates its selected operands in source order using the same registers.
use super::*;
use run::pure::StraightLine;

// Bound extra compilation work and recursion across the whole projection.
pub(super) const MAX_BRANCHES: usize = 16;

pub(super) struct RowExpr(Plan);

enum Plan {
    Linear(StraightLine),
    Branch(Box<Branch>),
}

enum Branch {
    Unary(UnaryOp, RowExpr),
    Binary {
        op: ScalarOp,
        left: RowExpr,
        right: RowExpr,
    },
    Chain {
        first: RowExpr,
        rest: Vec<(ScalarOp, RowExpr)>,
    },
    Select {
        condition: RowExpr,
        yes: RowExpr,
        no: Option<RowExpr>,
    },
    Guard {
        condition: RowExpr,
        early: RowExpr,
        rest: RowExpr,
    },
    Block(RowExpr),
    Call {
        args: Vec<(usize, RowExpr)>,
        defaults: Vec<(usize, Scalar)>,
        target: Target,
    },
}

enum Target {
    Method(method::GuardedMethod),
    Helper {
        params: Vec<Guard>,
        body: RowExpr,
        result: Guard,
    },
}

// A row's return escapes the whole enclosing function. Only a helper's
// tail return is equivalent to the value of the returned expression.
fn statement_value(statement: &Stmt, tail: bool) -> Option<&Expr> {
    match statement {
        Stmt::Expr(value) => Some(value),
        Stmt::Return { value, .. } if tail => value.as_ref(),
        _ => None,
    }
}

pub(super) struct Compiler<'a> {
    pub(super) session: &'a Session,
    pub(super) frame: &'a Frame,
    pub(super) names: &'a [&'a str],
    pub(super) indexed: &'a [&'a Expr],
    pub(super) helpers: &'a [(&'a str, Rc<Function>)],
    pub(super) methods: &'a [Method<'a>],
}

impl Compiler<'_> {
    pub(super) fn compile(&self, expr: &Expr, branches: &mut usize) -> Option<RowExpr> {
        self.expression(expr, branches, false)
    }

    fn expression(&self, expr: &Expr, branches: &mut usize, tail: bool) -> Option<RowExpr> {
        // Keep ordinary arithmetic, including nested arithmetic helpers,
        // in a single register plan. Split only at a control-flow boundary.
        let cost = match &expr.kind {
            ExprKind::ComparisonChain { rest, .. } => rest.len(),
            ExprKind::If { .. }
            | ExprKind::Block(_)
            | ExprKind::Binary {
                op: BinaryOp::And | BinaryOp::Or,
                ..
            } => 1,
            _ => {
                if let Some(plan) = lower::projection(
                    self.session,
                    self.frame,
                    self.names,
                    self.indexed,
                    self.helpers,
                    expr,
                ) {
                    return Some(RowExpr(Plan::Linear(plan)));
                }
                1
            }
        };
        *branches = branches.checked_sub(cost)?;
        let branch = match &expr.kind {
            ExprKind::Unary {
                op: op @ (UnaryOp::Neg | UnaryOp::Invert | UnaryOp::Not),
                expr,
            } => Branch::Unary(*op, self.compile(expr, branches)?),
            ExprKind::Binary { op, left, right } => Branch::Binary {
                op: ScalarOp::new(*op),
                left: self.compile(left, branches)?,
                right: self.compile(right, branches)?,
            },
            ExprKind::ComparisonChain { first, rest } if !rest.is_empty() => Branch::Chain {
                first: self.compile(first, branches)?,
                rest: rest
                    .iter()
                    .map(|(op, rhs)| {
                        Some((ScalarOp::new(comparison(op)?), self.compile(rhs, branches)?))
                    })
                    .collect::<Option<_>>()?,
            },
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => Branch::Select {
                condition: self.compile(condition, branches)?,
                yes: self.expression(then_branch, branches, tail)?,
                no: match else_branch {
                    Some(other) => Some(self.expression(other, branches, tail)?),
                    None => None,
                },
            },
            ExprKind::Block(items) => match items.as_slice() {
                [statement] => Branch::Block(self.expression(
                    statement_value(statement, tail)?,
                    branches,
                    tail,
                )?),
                // A helper may spell its choice as a guard clause followed
                // by a tail expression. The first branch must always return.
                [Stmt::Expr(first), last] if tail => {
                    let ExprKind::If {
                        condition,
                        then_branch,
                        else_branch: None,
                    } = &first.kind
                    else {
                        return None;
                    };
                    let ExprKind::Block(yes) = &then_branch.kind else {
                        return None;
                    };
                    if !matches!(yes.as_slice(), [Stmt::Return { .. }]) {
                        return None;
                    }
                    *branches = branches.checked_sub(1)?;
                    Branch::Guard {
                        condition: self.compile(condition, branches)?,
                        early: self.expression(then_branch, branches, true)?,
                        rest: self.expression(statement_value(last, true)?, branches, true)?,
                    }
                }
                _ => return None,
            },
            ExprKind::Call { callee, args } => {
                let callee = Callee::parse(callee)?;
                let (fun, target) = if let Some(method) =
                    self.methods.iter().find(|m| m.callee == callee)
                {
                    (&method.fun, Target::Method(method.guard()))
                } else {
                    if callee.member.is_some() {
                        return None;
                    }
                    let (_, fun) = self.helpers.iter().find(|(n, _)| *n == callee.binding)?;
                    let (guards, result) = Leaf::projection_signature(self.session, fun)?;
                    // A helper sees only its formals. No capture or call in its
                    // body may accidentally resolve against the caller's scope.
                    let names: Vec<_> = fun.params.iter().map(|(name, _)| name.as_str()).collect();
                    let inner = Compiler {
                        session: self.session,
                        frame: self.frame,
                        names: &names,
                        indexed: &[],
                        helpers: &[],
                        methods: &[],
                    };
                    let generator::Body::Ordinary(body) = &fun.body else {
                        return None;
                    };
                    let body = inner.expression(body, branches, true)?;
                    (
                        fun,
                        Target::Helper {
                            params: guards.to_vec(),
                            body,
                            result,
                        },
                    )
                };
                if args.len() > fun.params.len() {
                    return None;
                }
                let mut compiled = args
                    .iter()
                    .map(|arg| Some((0, self.compile(&arg.value, branches)?)))
                    .collect::<Option<Vec<_>>>()?;
                let mut defaults = Vec::new();
                Signature::Closure(fun).each_slot(args, |slot, source| {
                    if let Some(arg) = source {
                        compiled[arg.input].0 = slot;
                    } else {
                        defaults.push((slot, leaf::literal(fun.defaults.get(slot)?.as_deref()?)?));
                    }
                    Some(())
                })?;
                Branch::Call {
                    args: compiled,
                    defaults,
                    target,
                }
            }
            _ => return None,
        };
        Some(RowExpr(Plan::Branch(Box::new(branch))))
    }
}

impl RowExpr {
    /// The caller verifies that the row is a single, unchanged range index.
    pub(super) fn integer_range(&self) -> Option<run::pure::IntegerRange> {
        match &self.0 {
            Plan::Linear(plan) => plan.integer_range(),
            Plan::Branch(_) => None,
        }
    }

    #[inline]
    pub(super) fn run(
        &self,
        parameters: usize,
        registers: &mut [Scalar; REGISTERS],
        depth: usize,
    ) -> Option<Scalar> {
        match &self.0 {
            Plan::Linear(plan) => plan.run(parameters, registers, depth),
            // Only a reached operand must pass its depth checks.
            Plan::Branch(branch) => branch.run(parameters, registers, depth + 1),
        }
    }
}

impl Branch {
    fn run(
        &self,
        parameters: usize,
        registers: &mut [Scalar; REGISTERS],
        depth: usize,
    ) -> Option<Scalar> {
        match self {
            Self::Unary(op, value) => value.run(parameters, registers, depth)?.unary(*op).ok(),
            Self::Binary { op, left, right } => {
                let lhs = left.run(parameters, registers, depth)?;
                if matches!(op.op, BinaryOp::And | BinaryOp::Or) {
                    let Scalar::Bool(flag) = lhs else { return None };
                    if matches!((flag, op.op), (false, BinaryOp::And) | (true, BinaryOp::Or)) {
                        return Some(lhs);
                    }
                }
                op.apply(lhs, right.run(parameters, registers, depth)?)
            }
            Self::Chain { first, rest } => {
                let mut left = first.run(parameters, registers, depth)?;
                for (op, operand) in rest {
                    let right = operand.run(parameters, registers, depth)?;
                    match op.apply(left, right)? {
                        Scalar::Bool(false) => return Some(Scalar::Bool(false)),
                        Scalar::Bool(true) => left = right,
                        _ => return None,
                    }
                }
                Some(Scalar::Bool(true))
            }
            Self::Select { condition, yes, no } => {
                match condition.run(parameters, registers, depth)? {
                    Scalar::Bool(true) => yes.run(parameters, registers, depth),
                    Scalar::Bool(false) => match no {
                        Some(no) => no.run(parameters, registers, depth),
                        None => Some(Scalar::Unit),
                    },
                    _ => None,
                }
            }
            Self::Block(value) => value.run(parameters, registers, depth),
            Self::Guard {
                condition,
                early,
                rest,
            } => {
                // The tail is outside the if, at the enclosing block's depth.
                match condition.run(parameters, registers, depth + 1)? {
                    Scalar::Bool(true) => early.run(parameters, registers, depth + 1),
                    Scalar::Bool(false) => rest.run(parameters, registers, depth),
                    _ => None,
                }
            }
            Self::Call {
                args,
                defaults,
                target,
            } => {
                // Session::call reserves three levels; a conversion needs
                // two more. Keep the caller's parameters intact for siblings.
                let call_depth = depth + 3;
                if call_depth + 2 > NESTING_LIMIT {
                    return None;
                }
                let mut locals = [Scalar::Unit; REGISTERS];
                for (slot, arg) in args {
                    locals[*slot] = arg.run(parameters, registers, depth)?;
                }
                for &(slot, value) in defaults {
                    locals[slot] = value;
                }
                match target {
                    Target::Method(method) => method.run(&locals, call_depth),
                    Target::Helper {
                        params,
                        body,
                        result,
                    } => {
                        for (i, guard) in params.iter().enumerate() {
                            locals[i] = guard.accept(locals[i])?;
                        }
                        let value = body.run(params.len(), &mut locals, call_depth)?;
                        match result {
                            Guard::Unit => Some(Scalar::Unit),
                            guard => guard.accept(value),
                        }
                    }
                }
            }
        }
    }
}
