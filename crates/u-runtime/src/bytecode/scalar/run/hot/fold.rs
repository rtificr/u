//! A range body consisting of one pure scalar assignment can keep its
//! inputs in registers between polls. No loop is reordered or reassociated.
use super::*;

const INPUTS: usize = pure::REGISTERS / 2;

pub(super) struct Fold {
    // Register zero is the index, one is the current destination value.
    slots: Vec<Register>,
    body: pure::StraightLine,
    store_depth: usize,
}

pub(super) enum Resume {
    Header,
    End,
    // The poll and index have already been consumed. Run this body's first
    // instruction normally to preserve coercions, errors and source spans.
    Item(i64),
}

impl Fold {
    pub(super) fn compile(
        code: &ProgramCode<'_>,
        pc: usize,
        index: usize,
        exit: usize,
    ) -> Option<Self> {
        let end = exit.checked_sub(3)?;
        let [Op::Assign(dst, depth, _), Op::Drop(1), Op::Jump(back)] = &code.ops[end..exit] else {
            return None;
        };
        if *back != pc || end <= pc {
            return None;
        }
        let idx = Register::Local(index.try_into().ok()?);
        let dst = Register::lower(*dst)?;
        if idx == dst {
            return None;
        }
        let mut slots = vec![idx, dst];
        let body = pure::StraightLine::lower(
            code,
            pc + 1,
            INPUTS,
            |address| {
                let slot = Register::lower(address)?;
                if let Some(i) = slots.iter().position(|&r| r == slot) {
                    return Some(i);
                }
                if slots.len() == INPUTS {
                    return None;
                }
                slots.push(slot);
                Some(slots.len() - 1)
            },
            |id| {
                let fun = code.functions.get(id)?;
                Some(pure::Inline {
                    params: &fun.params,
                    result: fun.result,
                    plan: fun.inline.as_ref()?,
                })
            },
            |at, _| at == end,
        )?;
        Some(Self {
            slots,
            body,
            store_depth: depth.checked_add(2)?,
        })
    }

    pub(super) fn prefix(
        &self,
        session: &Session,
        depth: usize,
        locals: &mut [Slot],
        globals: &mut [(Slot, CellRef)],
        range: &mut NativeIterator,
        scratch: &mut [Scalar; pure::REGISTERS],
    ) -> Option<Resume> {
        if depth + self.store_depth > NESTING_LIMIT {
            return None;
        }
        let dst = self.slots[1];
        if dst.slot(locals, globals).constant {
            return None;
        }
        session.heap.try_pure_pulls(|limit| {
            for (i, r) in self.slots.iter().enumerate().skip(1) {
                scratch[i] = r.read(locals, globals);
            }
            let mut used = 0;
            let resume = loop {
                if used == limit {
                    break Resume::Header;
                }
                used += 1;
                let Some(n) = range.advance_range() else {
                    break Resume::End;
                };
                scratch[0] = Scalar::Int(n);
                let Some(value) = self.body.run(INPUTS, scratch, depth) else {
                    break Resume::Item(n);
                };
                // Only exact replacement is pure. The VM owns a change of
                // kind, including int-to-float widening at the destination.
                if std::mem::discriminant(&value) != std::mem::discriminant(&scratch[1]) {
                    break Resume::Item(n);
                }
                scratch[1] = value;
            };
            // No collection, callback or visible read can occur in the
            // prefix. Publish its last store before any of those can run.
            if used > 1 || matches!(resume, Resume::Header) {
                dst.write(locals, globals, |slot| {
                    slot.value = scratch[1];
                    true
                });
            }
            Some((resume, used))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_stop_at_a_poll_and_preserve_a_partially_consumed_range() {
        let text = r#"
fn checked() -> int {
    let total: int = 9
    for i in range(10) { total += 6 / (i - 2) }
    total
}
checked()
"#;
        let program = u_syntax::parse("fold.u", text).unwrap();
        Interpreter::default()
            .run_frame("fold.u".into(), text.into(), |session, frame| {
                let code = crate::bytecode::scalar::compile(session, &program, frame).unwrap();
                let plan = code
                    .fast
                    .iter()
                    .find_map(|fast| match &fast.0 {
                        Step::Next(.., Some(fold)) => Some(fold),
                        _ => None,
                    })
                    .expect("the range assignment should have a pure plan");
                let mut locals = [Slot::EMPTY; 2];
                locals[0].value = Scalar::Int(9);
                locals[0].guard = Guard::Int;
                let mut range = NativeIterator::Range(0..10);
                let mut scratch = [Scalar::Unit; pure::REGISTERS];
                let run = |locals: &mut [Slot], range: &mut NativeIterator, scratch: &mut _| {
                    plan.prefix(session, 0, locals, &mut [], range, scratch)
                };

                for _ in 1..session.heap.quiet_ticks() {
                    session.heap.safepoint();
                }
                assert!(matches!(
                    run(&mut locals, &mut range, &mut scratch),
                    Some(Resume::Header)
                ));
                assert!(matches!(locals[0].value, Scalar::Int(6)));
                assert_eq!(session.heap.quiet_ticks(), 0);
                assert!(run(&mut locals, &mut range, &mut scratch).is_none());
                session.heap.safepoint();

                let available = session.heap.quiet_ticks();
                assert!(matches!(
                    run(&mut locals, &mut range, &mut scratch),
                    Some(Resume::Item(2))
                ));
                assert_eq!(session.heap.quiet_ticks(), available - 2);
                assert!(matches!(locals[0].value, Scalar::Int(0)));
                assert_eq!(range.advance_range(), Some(3));
                Ok(Value::Unit)
            })
            .unwrap();
    }
}
