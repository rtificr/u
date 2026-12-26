//! Fuse a read, one primitive operation and a write to the same dictionary
//! entry. An already-pulled row is still available to the interpreter on
//! every miss, including during a collection or after a receiver change.
use super::*;
use indexmap::map::Entry;
use ops::{Scalar, ScalarOp};
use u_syntax::BindingPattern;

#[cfg(test)]
mod tests;

pub(super) struct Update {
    receiver: String,
    row_type: Type,
    revision: Rc<()>,
    fallback: Option<Scalar>,
    op: ScalarOp,
    operand: Scalar,
}

fn literal(expr: &Expr) -> Option<Scalar> {
    match expr.kind {
        ExprKind::Int(n) => Some(Scalar::Int(n)),
        ExprKind::Float(n) => Some(Scalar::Float(n)),
        ExprKind::Bool(b) => Some(Scalar::Bool(b)),
        _ => None,
    }
}

fn slot<'a>(expr: &'a Expr, row: &str) -> Option<&'a str> {
    let ExprKind::Index { target, index } = &expr.kind else {
        return None;
    };
    let (ExprKind::Name(name), ExprKind::Name(key)) = (&target.kind, &index.kind) else {
        return None;
    };
    (key == row && name != row).then_some(name)
}

impl Update {
    pub(super) fn compile(
        session: &Session,
        frame: &Frame,
        binding: &BindingPattern,
        body: &Expr,
    ) -> Option<Box<Self>> {
        let BindingPattern::Name(row, span) = binding else {
            return None;
        };
        if row == "_" || session.config.borrow().engine != Engine::Auto {
            return None;
        }
        let expr = match &body.kind {
            ExprKind::Block(items) => {
                let [Stmt::Expr(expr)] = items.as_slice() else {
                    return None;
                };
                expr
            }
            _ => body,
        };
        let (target, left, op, operand) = match &expr.kind {
            ExprKind::Assign { target, value } => {
                let ExprKind::Binary { left, op, right } = &value.kind else {
                    return None;
                };
                (target, Some(left), *op, literal(right)?)
            }
            ExprKind::CompoundAssign { target, op, value } => (target, None, *op, literal(value)?),
            ExprKind::Update { target, increment } => (
                target,
                None,
                if *increment {
                    BinaryOp::Add
                } else {
                    BinaryOp::Sub
                },
                Scalar::Int(1),
            ),
            _ => return None,
        };
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            return None;
        }
        let receiver = slot(target, row)?;
        let fallback = if let Some(left) = left {
            if let ExprKind::Call { callee, args } = &left.kind {
                let ExprKind::Member {
                    target,
                    name,
                    qualified: false,
                } = &callee.kind
                else {
                    return None;
                };
                let SimpleMethod::Lookup("get", key, Some(default)) =
                    SimpleMethod::parse(name, args)?
                else {
                    return None;
                };
                if !matches!(&target.kind, ExprKind::Name(n) if n == receiver)
                    || !matches!(&key.kind, ExprKind::Name(n) if n == row)
                {
                    return None;
                }
                // The default is eager even on a hit. Only a literal can
                // be discarded here without evaluating the expression.
                Some(literal(default)?)
            } else if slot(left, row)? == receiver {
                None
            } else {
                return None;
            }
        } else {
            None
        };
        let target = frame.env.binding(receiver)?;
        let cell = target.try_borrow().ok()?;
        if cell.dynamic_import || !matches!(cell.value, Value::Dict(_)) {
            return None;
        }
        if fallback.is_some() {
            contract::method(&cell.value, "get")?;
        }
        Some(Box::new(Self {
            receiver: receiver.into(),
            row_type: session.inferred(&frame.source, span).unwrap_or(Type::Any),
            revision: session.config.borrow().inferred_revision.clone(),
            fallback,
            op: ScalarOp::new(op),
            operand,
        }))
    }

    pub(super) fn commit(
        &self,
        session: &Session,
        frame: &Frame,
        item: &Value,
        iter: &Value,
    ) -> Option<()> {
        let config = session.config.borrow();
        if config.engine != Engine::Auto
            || !Rc::ptr_eq(&self.revision, &config.inferred_revision)
            || session.heap.quiet_ticks() == 0
        {
            return None;
        }
        // The deepest case is block, assignment, binary, call, three
        // levels for the native method and two for dictionary key checking.
        let _depth = session.reserve_depth(9).ok()?;
        let target = frame.env.binding(&self.receiver)?;
        let cell = target.try_borrow().ok()?;
        let Value::Dict(dict) = &cell.value else {
            return None;
        };
        if cell.dynamic_import {
            return None;
        }
        let ty = session.types.dict_type(dict)?;
        let Type::Dict(key_type, value_type) = &*ty else {
            return None;
        };
        let mut entries = dict.try_borrow_mut().ok()?;
        let mut write = |row: &Value, first: bool| {
            if !contract::unchanged(&self.row_type, row) || !contract::unchanged(key_type, row) {
                return None;
            }
            let entry = entries.entry(key(row).ok()?);
            let left = match &entry {
                Entry::Occupied(existing) => Scalar::from_value(existing.get())?,
                Entry::Vacant(_) => self.fallback?,
            };
            let value = self.op.apply(left, self.operand)?.value();
            if !contract::unchanged(value_type, &value) {
                return None;
            }
            // The first store registers this allocation. Nothing can
            // remove it from the collector's table before the next poll.
            if first {
                session.heap.track(dict);
            }
            entry.insert_entry(value);
            Some(())
        };
        write(item, true)?;
        // Only direct ranges and value snapshots support peek_row. A
        // successful write proves that both the consumed row and the old
        // value are primitive. Charge one pull and one store together,
        // leaving any miss (including EOF) for the next ordinary pull.
        if let Value::Iterator(cursor) = iter {
            session.heap.try_pure_pulls(|ticks| {
                let mut cursor = cursor.try_borrow_mut().ok()?;
                let mut used = 0;
                while used + 2 <= ticks && cursor.peek_row(|row| write(row, false)).is_some() {
                    cursor.advance();
                    used += 2;
                }
                Some(((), used))
            });
        }
        Some(())
    }
}
