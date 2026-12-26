//! A generator can finish several ordinary append-only iterations without
//! materializing a row scope. Stop *before* a row that may enter the final
//! branch, suspend, require a conversion or run a collection. Neither the
//! immutable program nor the suspended cursor caches any lexical values.
use super::*;
use ops::{Scalar, ScalarOp};
use u_syntax::{BindingPattern, CallArg};

pub(super) struct Plan {
    row: Span,
    writes: Box<[Write]>,
    test: Option<Test>,
}

struct Write {
    target: String,
    method: &'static str,
    // None reads the iteration variable.
    literal: Option<Scalar>,
}

struct Test {
    target: usize,
    op: ScalarOp,
    limit: Limit,
}

enum Limit {
    Literal(i64),
    Name(String),
}

fn method(expr: &Expr) -> Option<(&str, &str, &[CallArg])> {
    let ExprKind::Call { callee, args } = &expr.kind else {
        return None;
    };
    let ExprKind::Member {
        target,
        name,
        qualified: false,
    } = &callee.kind
    else {
        return None;
    };
    let ExprKind::Name(owner) = &target.kind else {
        return None;
    };
    Some((owner, name, args))
}

impl Test {
    fn compile(expr: &Expr, row: &str, writes: &[Write]) -> Option<Self> {
        let ExprKind::Binary { left, op, right } = &expr.kind else {
            return None;
        };
        use BinaryOp::*;
        if !matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
            return None;
        }
        let (name, "len", []) = method(left)? else {
            return None;
        };
        let target = writes.iter().position(|write| write.target == name)?;
        let limit = match &right.kind {
            ExprKind::Int(n) => Limit::Literal(*n),
            ExprKind::Name(name) if name != row => Limit::Name(name.clone()),
            _ => return None,
        };
        Some(Self {
            target,
            op: ScalarOp::new(*op),
            limit,
        })
    }

    fn falls_through(&self, len: usize, limit: Scalar) -> bool {
        matches!(
            self.op.apply(Scalar::Int(len as i64), limit),
            Some(Scalar::Bool(false))
        )
    }

    fn limit(&self, frame: &Frame) -> Option<Scalar> {
        let n = match &self.limit {
            Limit::Literal(n) => *n,
            Limit::Name(name) => {
                let cell = frame.env.binding(name)?;
                let Value::Int(n) = cell.try_borrow().ok()?.value else {
                    return None;
                };
                n
            }
        };
        Some(Scalar::Int(n))
    }
}

impl Plan {
    pub(super) fn compile(binding: &BindingPattern, body: &Expr) -> Option<Box<Self>> {
        let (BindingPattern::Name(row, span), ExprKind::Block(items)) = (binding, &body.kind)
        else {
            return None;
        };
        // Bound guard work and memory even for generated loop bodies.
        const MAX_WRITES: usize = 4;
        if row == "_" || items.is_empty() || items.len() > MAX_WRITES + 1 {
            return None;
        }
        let mut writes = Vec::new();
        let mut test = None;
        for (index, item) in items.iter().enumerate() {
            let Stmt::Expr(expr) = item else { return None };
            // Only the test can run on the fallthrough path. If it could
            // succeed the *entire* iteration uses the ordinary steps.
            if let ExprKind::If {
                condition,
                else_branch: None,
                ..
            } = &expr.kind
                && index + 1 == items.len()
            {
                test = Some(Test::compile(condition, row, &writes)?);
                break;
            }
            let (target, name, [arg]) = method(expr)? else {
                return None;
            };
            if target == row || arg.name.is_some() || arg.spread.is_some() {
                return None;
            }
            let method = match name {
                "push" => "push",
                "append" => "append",
                _ => return None,
            };
            let literal = match &arg.value.kind {
                ExprKind::Name(name) if name == row => None,
                ExprKind::Int(n) => Some(Scalar::Int(*n)),
                ExprKind::Float(n) => Some(Scalar::Float(*n)),
                ExprKind::Bool(v) => Some(Scalar::Bool(*v)),
                _ => return None,
            };
            writes.push(Write {
                target: target.to_owned(),
                method,
                literal,
            });
        }
        if writes.len() > MAX_WRITES {
            return None;
        }
        Some(Box::new(Self {
            row: span.clone(),
            writes: writes.into_boxed_slice(),
            test,
        }))
    }

    /// None means this loop's source or destinations are unsupported.
    /// A transient guard failure consumes zero rows and permits a retry.
    pub(super) fn consume(&self, session: &Session, frame: &Frame, iter: &Value) -> Option<usize> {
        let rows = session.heap.quiet_ticks() / (1 + self.writes.len());
        if session.config.borrow().engine != Engine::Auto || rows == 0 {
            return Some(0);
        }
        // Next has already reserved its depth. Allow for the block, test,
        // call, receiver, argument and narrowing, or retain the precise trap.
        let Ok(_depth) = session.reserve_depth(8) else {
            return Some(0);
        };
        let Value::Iterator(input) = iter else {
            return None;
        };
        let Ok(mut cursor) = input.try_borrow_mut() else {
            return Some(0);
        };
        if !matches!(
            *cursor,
            NativeIterator::Values(_) | NativeIterator::Range(_)
        ) {
            return None;
        }

        // Re-read checker metadata and actual storage on every entry, also
        // after resume or a host callback. No implicit widening is allowed.
        let row = session.inferred(&frame.source, &self.row)?;
        if !matches!(row, Type::Int | Type::Bool | Type::Float | Type::Unit) {
            return None;
        }
        let mut stop = None;
        let mut outputs = Vec::new();
        for write in &self.writes {
            let cell = frame.env.binding(&write.target)?;
            let Ok(binding) = cell.try_borrow() else {
                return Some(0);
            };
            let Value::Array(array) = &binding.value else {
                return None;
            };
            if outputs.iter().any(|other| Rc::ptr_eq(array, other)) {
                return None;
            }
            let Ok(items) = array.try_borrow_mut() else {
                return Some(0);
            };
            if let Some(test) = &self.test
                && test.target == outputs.len()
            {
                // When every row branches, leave before allocating output
                // guards. Reuse both the receiver and test on longer runs.
                let limit = test.limit(frame)?;
                if !test.falls_through(items.len() + 1, limit) {
                    return Some(0);
                }
                contract::method(&binding.value, "len")?;
                stop = Some((test, items.len(), limit));
            }
            drop(items);
            contract::method(&binding.value, write.method)?;
            let ty = session.array_element_hint(array)?.ty;
            let exact = match write.literal {
                Some(value) => {
                    matches!(ty, Type::Int | Type::Bool | Type::Float)
                        && contract::unchanged(&ty, &value.value())
                }
                None => ty == row,
            };
            if !exact {
                return None;
            }
            outputs.push(array.clone());
        }
        // Exactly one pull and one track per write. The budget excludes
        // the first tick that could run finalizers. A primitive row cannot
        // escape, own a destructor, or change a checked allocation contract.
        let mut count = 0;
        while count < rows {
            if count != 0
                && let Some((test, len, limit)) = stop
                && !test.falls_through(len + count + 1, limit)
            {
                break;
            }
            let exact = match &*cursor {
                NativeIterator::Values(items) => items
                    .as_slice()
                    .first()
                    .is_some_and(|v| contract::unchanged(&row, v)),
                NativeIterator::Range(range) => !range.is_empty() && row == Type::Int,
                _ => false,
            };
            if !exact {
                break;
            }
            session.heap.safepoint();
            let item = cursor.advance().expect("guarded native item");
            for (array, write) in outputs.iter().zip(self.writes.iter()) {
                session.heap.track(array);
                array.borrow_mut().push(match write.literal {
                    Some(literal) => literal.value(),
                    None => item.clone(),
                });
            }
            count += 1;
        }
        Some(count)
    }
}

#[cfg(test)]
mod tests;
