//! Scalar updates over an integer range between ordinary safepoints.
//! Reuse the current lexical cell and cursor, including through aliases.
use super::*;

pub(crate) struct RangeRows<'a> {
    assignment: &'a RowAssignment,
    cursor: &'a RefCell<NativeIterator>,
    body: run::pure::IntegerRange,
}

impl RowAssignment {
    pub(crate) fn range_rows<'a>(&'a self, iter: &'a Value) -> Option<RangeRows<'a>> {
        let Value::Iterator(cursor) = iter else {
            return None;
        };
        if !matches!(self.store, Store::Scalar(_))
            || self.rhs.tuple
            || !self.rhs.captures.is_empty()
            || !self.rhs.filters.is_empty()
            || !matches!(self.rhs.params.as_slice(), [Guard::Int | Guard::Any])
            || !matches!(
                *cursor.try_borrow().ok()?,
                NativeIterator::Range(_) | NativeIterator::Stepped { .. }
            )
        {
            return None;
        }
        let Output::Scalar(expr) = &self.rhs.element else {
            return None;
        };
        Some(RangeRows {
            assignment: self,
            cursor,
            body: expr.integer_range()?,
        })
    }
}

impl RangeRows<'_> {
    /// Called only after an ordinary pull and a successful guarded store.
    /// Reload the destination after every such pull. A collection can call
    /// back into U, consume part of this range or change the destination.
    pub(crate) fn prefix(&self, session: &Session) {
        let plan = self.assignment;
        let Store::Scalar(op) = plan.store else {
            return;
        };
        let depth = session.depth.get() + plan.depth;
        if depth + 2 > NESTING_LIMIT || !active(session, &plan.rhs.revision) {
            return;
        }
        session.heap.try_pure_pulls(|limit| {
            let mut cursor = self.cursor.try_borrow_mut().ok()?;
            if !matches!(
                *cursor,
                NativeIterator::Range(_) | NativeIterator::Stepped { .. }
            ) {
                return None;
            }
            let mut target = plan.target.try_borrow_mut().ok()?;
            if target.constant || target.dynamic_import {
                return None;
            }
            let guard = match &target.annotation {
                Some(hint) => Guard::for_type(&hint.ty)?,
                None => Guard::Any,
            };
            let mut current = Scalar::from_value(&target.value)?;
            let mut scratch = [Scalar::Unit; REGISTERS];
            let mut used = 0;
            while used < limit {
                // On a mismatch or overflow both the pull and its tick
                // belong to the normal evaluator, with the original spans.
                let Some(value) = cursor.peek_row(|item| {
                    let Value::Int(index) = *item else {
                        return None;
                    };
                    let rhs = self.body.run(index, &mut scratch, depth)?;
                    guard.accept(match op {
                        Some(op) => op.apply(current, rhs)?,
                        None => rhs,
                    })
                }) else {
                    break;
                };
                cursor.advance_range();
                current = value;
                used += 1;
            }
            // Only plain scalars were replaced. No observer or finalizer
            // could run until this borrow is released before the next pull.
            if used > 0 {
                target.value = current.value();
            }
            Some(((), used))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(body: &str) -> (Interpreter, Box<RowAssignment>) {
        let file = "range-update.u";
        let text = format!("let out:int=0; let k=2; for i in range(0) {{ {body} }}");
        let ast = u_syntax::parse(file, &text).unwrap();
        let mut vm = Interpreter::default();
        vm.run(&ast, file, &text).unwrap();
        let Some(Stmt::Expr(expr)) = ast.items.last() else {
            panic!()
        };
        let ExprKind::For { binding, body, .. } = &expr.kind else {
            panic!()
        };
        let frame = Frame::scoped(vm.session.env.clone(), &Source::new(file.into(), text));
        let plan = RowAssignment::compile(&vm.session, &frame, binding, body).unwrap();
        (vm, plan)
    }

    #[test]
    fn failing_update_keeps_its_pull_and_tick() {
        let (vm, plan) = fixture("out += 12 / (i-3)");
        let session = &vm.session;
        let cursor = Rc::new(RefCell::new(NativeIterator::Range(1..6)));
        let iter = Value::Iterator(cursor.clone());
        let rows = plan.range_rows(&iter).unwrap();
        let before = session.heap.quiet_ticks();
        rows.prefix(session);
        assert_eq!(session.heap.quiet_ticks(), before - 2);
        assert!(matches!(session.env.get("out"), Some(Value::Int(-18))));
        rows.prefix(session);
        assert_eq!(session.heap.quiet_ticks(), before - 2);
        assert_eq!(cursor.borrow_mut().advance_range(), Some(3));
        plan.target.borrow_mut().value = Value::Int(i64::MAX);
        rows.prefix(session);
        assert_eq!(cursor.borrow_mut().advance_range(), Some(4));
        assert_eq!(session.heap.quiet_ticks(), before - 2);
    }

    #[test]
    fn stepped_updates_publish_before_collection_and_reload_the_live_cell() {
        let (vm, plan) = fixture("out += i");
        let session = &vm.session;
        let heap = &session.heap;
        let cursor = Rc::new(RefCell::new(NativeIterator::Stepped {
            next: 9,
            end: 0,
            step: -2,
        }));
        let iter = Value::Iterator(cursor.clone());
        let rows = plan.range_rows(&iter).unwrap();
        for _ in 2..heap.quiet_ticks() {
            heap.safepoint();
        }
        rows.prefix(session);
        assert_eq!(heap.quiet_ticks(), 0);
        assert!(matches!(session.env.get("out"), Some(Value::Int(16))));
        rows.prefix(session);
        assert_eq!(cursor.borrow_mut().advance_range(), Some(5));
        heap.safepoint();
        let before = heap.quiet_ticks();
        plan.target.borrow_mut().value = Value::Int(20);
        rows.prefix(session);
        assert_eq!(heap.quiet_ticks(), before - 2);
        assert!(matches!(session.env.get("out"), Some(Value::Int(24))));
        assert!(cursor.borrow_mut().advance_range().is_none());
    }

    #[test]
    fn changed_hints_borrows_and_depth_decline_without_pulling() {
        let (mut vm, plan) = fixture("out = i * 2");
        let cursor = Rc::new(RefCell::new(NativeIterator::Range(1..10)));
        let iter = Value::Iterator(cursor.clone());
        let rows = plan.range_rows(&iter).unwrap();
        let before = vm.session.heap.quiet_ticks();
        {
            let _depth = vm.session.reserve_depth(NESTING_LIMIT - 3).unwrap();
            rows.prefix(&vm.session);
        }
        {
            let _cell = plan.target.borrow();
            rows.prefix(&vm.session);
        }
        {
            let _cursor = cursor.borrow();
            rows.prefix(&vm.session);
        }
        vm.set_engine(Engine::Interpreter);
        rows.prefix(&vm.session);
        vm.set_engine(Engine::Auto);
        vm.set_expression_types(Default::default());
        rows.prefix(&vm.session);
        assert!(matches!(vm.session.env.get("out"), Some(Value::Int(0))));
        assert_eq!(vm.session.heap.quiet_ticks(), before);
        assert_eq!(cursor.borrow_mut().advance_range(), Some(1));
        let (_, capture) = fixture("out += i*k");
        assert!(capture.range_rows(&iter).is_none());
        let list = NativeIterator::Values(vec![Value::Int(1)].into_iter());
        assert!(
            plan.range_rows(&Value::Iterator(Rc::new(RefCell::new(list))))
                .is_none()
        );
    }
}
