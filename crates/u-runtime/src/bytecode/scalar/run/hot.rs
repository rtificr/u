//! Compact register instructions for the inner loop. One entry per scalar
//! opcode keeps all existing branch addresses, spans and slow-path behavior.
//! A guard miss leaves the PC and all operands at the start of the operation.
use super::*;

mod fold;

#[derive(Clone, Copy, PartialEq)]
enum Register {
    Local(u32),
    Global(u32),
}

impl Register {
    fn lower(address: Address) -> Option<Self> {
        Some(match address {
            Address::Local(i) => Self::Local(i.try_into().ok()?),
            Address::Global(i) => Self::Global(i.try_into().ok()?),
        })
    }

    #[inline]
    fn slot<'a>(self, slots: &'a [Slot], globals: &'a [(Slot, CellRef)]) -> &'a Slot {
        match self {
            Self::Local(i) => &slots[i as usize],
            Self::Global(i) => &globals[i as usize].0,
        }
    }

    #[inline]
    fn read(self, slots: &[Slot], globals: &[(Slot, CellRef)]) -> Scalar {
        self.slot(slots, globals).value
    }

    #[inline]
    fn write(
        self,
        slots: &mut [Slot],
        globals: &mut [(Slot, CellRef)],
        change: impl FnOnce(&mut Slot) -> bool,
    ) -> bool {
        match self {
            Self::Local(i) => change(&mut slots[i as usize]),
            Self::Global(i) => {
                let (slot, cell) = &mut globals[i as usize];
                if !change(slot) {
                    return false;
                }
                slot.commit(cell);
                true
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Operand {
    Slot(Register),
    Small(i32),
    Top,
    Previous,
}

impl Operand {
    fn lower(input: Input) -> Option<Self> {
        match input {
            Input::Read(address) => Some(Self::Slot(Register::lower(address)?)),
            Input::Literal(Scalar::Int(i)) => Some(Self::Small(i.try_into().ok()?)),
            Input::Temporary => Some(Self::Top),
            _ => None,
        }
    }

    #[inline]
    fn get(self, slots: &[Slot], globals: &[(Slot, CellRef)], stack: &[Scalar]) -> Scalar {
        match self {
            Self::Slot(r) => r.read(slots, globals),
            Self::Small(i) => Scalar::Int(i64::from(i)),
            Self::Top => *stack.last().expect("temporary"),
            Self::Previous => stack[stack.len() - 2],
        }
    }
}

impl Input {
    #[inline]
    fn read(self, slots: &[Slot], globals: &[(Slot, CellRef)], stack: &[Scalar]) -> Scalar {
        match self {
            Input::Read(Address::Local(i)) => slots[i].value,
            Input::Read(Address::Global(i)) => globals[i].0.value,
            Input::Literal(v) => v,
            Input::Temporary => *stack.last().expect("temporary"),
        }
    }
}

#[derive(Clone, Copy)]
struct Update {
    left: Register,
    op: ScalarOp,
    dest: Register,
    depth: u8,
}

impl Update {
    #[inline(always)]
    fn apply(
        self,
        rhs: Scalar,
        depth: usize,
        slots: &mut [Slot],
        globals: &mut [(Slot, CellRef)],
    ) -> bool {
        let lhs = self.left.read(slots, globals);
        depth + usize::from(self.depth) + 2 <= NESTING_LIMIT
            && self.dest.write(slots, globals, |slot| {
                !slot.constant && self.op.update(lhs, rhs, &mut slot.value)
            })
    }
}

#[derive(Clone, Copy)]
struct Entry {
    parameter: Guard,
    result: Guard,
    relative: u8,
    required: u8,
    start: u32,
    resume: u32,
}

impl Entry {
    // The argument and initial depth guards have passed. A leading test
    // over that argument and small literals can select a direct return
    // without allocating a frame. Only inspect the chosen arm. If it has
    // more work, start a real call there with the original return address.
    #[inline]
    fn early_return(
        &mut self,
        code: &ProgramCode<'_>,
        argument: Scalar,
        depth: usize,
    ) -> Option<Scalar> {
        let Step::Compute(a, op, b, Output::Branch(other)) = code.fast.get(self.start as usize)?.0
        else {
            return None;
        };
        let read = |operand| match operand {
            Operand::Slot(Register::Local(0)) => Some(argument),
            Operand::Small(n) => Some(Scalar::Int(i64::from(n))),
            _ => None,
        };
        let Scalar::Bool(test) = op.apply(read(a)?, read(b)?)? else {
            return None;
        };
        // Output::Branch consumes the following False instruction.
        let mut arm = if test {
            self.start.checked_add(2)?
        } else {
            other
        };
        if let Step::Depth(max) = code.fast.get(arm as usize)?.0 {
            if depth + max > NESTING_LIMIT {
                return None;
            }
            arm = arm.checked_add(1)?;
        }
        let Step::Return(input, _) = code.fast.get(arm as usize)?.0 else {
            self.start = arm;
            return None;
        };
        let value = match input {
            Input::Read(Address::Local(0)) => argument,
            Input::Literal(v) => v,
            _ => return None,
        };
        match self.result {
            Guard::Unit => Some(Scalar::Unit),
            guard => guard.accept(value),
        }
    }
}

#[derive(Clone, Copy)]
enum Output {
    Push,
    Call(Entry),
    Return(u32),
    Store {
        slot: Register,
        depth: u8,
        extra: u8,
        keep: bool,
    },
    Branch(u32),
    Compare {
        exit: u32,
        branch: bool,
    },
}

pub(in crate::bytecode::scalar) struct Fast(Step);

enum Step {
    Stop,
    Load(Register),
    Literal(Scalar),
    Direct {
        plan: Box<pure::Direct>,
        resume: u32,
        store: Option<Update>,
    },
    Call,
    Return(Input, usize),
    Compute(Operand, ScalarOp, Operand, Output),
    Store(Update, Operand, u32),
    Depth(usize),
    Jump(usize),
    Drop,
    Safepoint(usize),
    Next(usize, usize, usize, Guard, u8, Option<Box<fold::Fold>>),
}

impl Fast {
    pub(in crate::bytecode::scalar) fn compile(code: &ProgramCode<'_>) -> Vec<Self> {
        let mut steps: Vec<_> = (0..code.ops.len())
            .map(|pc| Self(Self::lower(code, pc).unwrap_or(Step::Stop)))
            .collect();
        for (pc, op) in code.ops.iter().enumerate() {
            if let Op::Next(index, exit, ..) = *op
                && let Some(plan) = fold::Fold::compile(code, pc, index, exit)
            {
                let Step::Next(.., batch) = &mut steps[pc].0 else {
                    unreachable!()
                };
                *batch = Some(Box::new(plan));
                // The checked back edge must revisit this header, including
                // after a collection or an ordinary type-changing store.
                steps[exit - 1] = Self(Step::Jump(pc));
            }
            if let Op::Call(id, ref args, depth, _) = *op
                && let Some((first, direct)) =
                    Self::direct(code, pc, &code.functions[id], args, depth)
            {
                steps[first] = Self(direct);
            }
        }
        steps
    }

    // Fuse a final run of argument reads with a pure helper. A branch
    // entering in the middle still sees every original instruction, including
    // the call. A failed guard resumes at the first read or depth check.
    fn direct(
        code: &ProgramCode<'_>,
        pc: usize,
        fun: &FunctionCode<'_>,
        args: &[BoundArg<'_>],
        depth: usize,
    ) -> Option<(usize, Step)> {
        fun.inline.as_ref()?;
        let count = fun.params.len();
        let mut inputs = Vec::with_capacity(count);
        let mut first = pc;
        while let Some(prev) = first.checked_sub(1) {
            match code.ops[prev] {
                Op::Depth(max, _) if max <= depth => (),
                _ if inputs.len() == count => break,
                Op::Load(a) => inputs.push(Input::Read(a)),
                Op::Constant(v) => inputs.push(Input::Literal(v)),
                _ => break,
            }
            first = prev;
        }
        if first == pc {
            return None;
        }
        // More complex arguments were already evaluated, including any
        // side effects. Keep them on the stack until every guard passes.
        inputs.resize(count, Input::Temporary);
        inputs.reverse();
        let plan = Box::new(pure::Direct::compile(fun, &inputs, args, depth)?);
        let mut resume = (pc + 1).try_into().ok()?;
        let mut store = None;
        // A discarded arithmetic assignment with a simple left read can
        // consume the pure result without touching the operand stack.
        if let [Op::Binary(op, Inputs::Stack, _), Op::Assign(dest, d, _), ..] = &code.ops[pc + 1..]
            && first > 0
            && plan.pending == 0
            && let Op::Load(left) = code.ops[first - 1]
            && let Some(next) = Self::discard(code, pc + 3)
        {
            first -= 1;
            resume = next;
            store = Some(Update {
                left: Register::lower(left)?,
                op: *op,
                dest: Register::lower(*dest)?,
                depth: (*d).try_into().ok()?,
            });
        }
        Some((
            first,
            Step::Direct {
                plan,
                resume,
                store,
            },
        ))
    }

    // A final expression in either arm of an if can reach its return
    // directly or through the unconditional jump to the shared epilogue.
    fn return_site(code: &ProgramCode<'_>, mut pc: usize) -> Option<usize> {
        if let Some(&Op::Jump(to)) = code.ops.get(pc) {
            pc = to;
        }
        matches!(code.ops.get(pc)?, Op::Return(_)).then_some(pc)
    }

    // A single computed argument can become the callee's only local
    // directly. Check both the call's depth and the first expression's
    // depth up front. On a miss the ordinary call performs both in order.
    fn entry(code: &ProgramCode<'_>, mut pc: usize) -> Option<Entry> {
        let mut caller_check = 0;
        if let Some(&Op::Depth(max, _)) = code.ops.get(pc) {
            caller_check = max;
            pc += 1;
        }
        let &Op::Call(id, _, relative, _) = code.ops.get(pc)? else {
            return None;
        };
        let fun = &code.functions[id];
        if fun.params.len() != 1 || fun.locals != 1 || fun.inline.is_some() {
            return None;
        }
        let mut start = fun.start;
        let mut required = caller_check.max(relative + 2);
        if let Op::Depth(max, _) = code.ops[start] {
            required = required.max(relative + max);
            start += 1;
        }
        Some(Entry {
            parameter: fun.params[0],
            result: fun.result,
            relative: relative.try_into().ok()?,
            required: required.try_into().ok()?,
            start: start.try_into().ok()?,
            resume: (pc + 1).try_into().ok()?,
        })
    }

    fn lower(code: &ProgramCode<'_>, pc: usize) -> Option<Step> {
        Some(match code.ops[pc] {
            Op::Load(address) => match Self::return_site(code, pc + 1) {
                Some(at) => Step::Return(Input::Read(address), at),
                None => Step::Load(Register::lower(address)?),
            },
            Op::Constant(v) => match Self::return_site(code, pc + 1) {
                Some(at) => Step::Return(Input::Literal(v), at),
                None => Step::Literal(v),
            },
            Op::Call(..) => Step::Call,
            Op::Return(..) => Step::Return(Input::Temporary, pc),
            Op::Depth(max, _) => Step::Depth(max),
            Op::Jump(to) => match code.ops.get(to) {
                Some(&Op::Next(i, exit, guard, d, _)) => {
                    Step::Next(i, to + 1, exit, guard, d, None)
                }
                _ => Step::Jump(to),
            },
            Op::Drop(1) => Step::Drop,
            Op::Safepoint(d) => Step::Safepoint(d),
            Op::Next(i, to, guard, d, _) => Step::Next(i, pc + 1, to, guard, d, None),
            Op::Binary(op, inputs, _) | Op::Compare(op, inputs, _, _) => {
                let (a, b) = if let Inputs::Pair(index) = inputs {
                    let (a, b) = code.operands[index];
                    (Operand::lower(a)?, Operand::lower(b)?)
                } else {
                    (Operand::Previous, Operand::Top)
                };
                if let Op::Compare(_, _, _, to) = code.ops[pc] {
                    // A direct condition can jump straight to the false arm.
                    let (exit, branch) = match code.ops.get(to) {
                        Some(&Op::False(target, _)) => (target, true),
                        _ => (to, false),
                    };
                    let exit = exit.try_into().ok()?;
                    return Some(Step::Compute(a, op, b, Output::Compare { exit, branch }));
                }
                let output = match code.ops.get(pc + 1..) {
                    Some([Op::False(to, _), ..]) => Output::Branch((*to).try_into().ok()?),
                    Some([Op::Assign(address, depth, _), rest @ ..]) => {
                        if let Operand::Slot(left) = a
                            && !matches!(b, Operand::Top | Operand::Previous)
                            && let Some(resume) = Self::discard(code, pc + 2)
                        {
                            return Some(Step::Store(
                                Update {
                                    left,
                                    op,
                                    dest: Register::lower(*address)?,
                                    depth: (*depth).try_into().ok()?,
                                },
                                b,
                                resume,
                            ));
                        }
                        let discard = matches!(rest.first(), Some(Op::Drop(1)));
                        Output::Store {
                            slot: Register::lower(*address)?,
                            depth: (*depth).try_into().ok()?,
                            extra: 1 + u8::from(discard),
                            keep: !discard,
                        }
                    }
                    _ => match (Self::return_site(code, pc + 1), Self::entry(code, pc + 1)) {
                        (Some(at), _) => Output::Return(at.try_into().ok()?),
                        (_, Some(entry)) => Output::Call(entry),
                        _ => Output::Push,
                    },
                };
                Step::Compute(a, op, b, output)
            }
            Op::Update(address, op, depth, _) => {
                let slot = Register::lower(address)?;
                Step::Store(
                    Update {
                        left: slot,
                        op,
                        dest: slot,
                        depth: depth.try_into().ok()?,
                    },
                    Operand::Small(1),
                    Self::discard(code, pc + 1)?,
                )
            }
            _ => return None,
        })
    }

    // A statement result can be discarded immediately or at a branch join.
    fn discard(code: &ProgramCode<'_>, pc: usize) -> Option<u32> {
        let target = match code.ops.get(pc) {
            Some(&Op::Jump(to)) => to,
            _ => pc,
        };
        match code.ops.get(target) {
            Some(Op::Drop(1)) => match code.ops.get(target + 1) {
                Some(&Op::Jump(next)) => next.try_into().ok(),
                _ => (target + 1).try_into().ok(),
            },
            _ => None,
        }
    }

    pub(super) fn available(&self) -> bool {
        !matches!(self.0, Step::Stop)
    }
}

impl Slot {
    // The current value has already passed its contract. A change of kind,
    // including int-to-float widening, goes through the ordinary store.
    #[inline(always)]
    fn replace_same(&mut self, value: Scalar, depth: usize) -> bool {
        if self.constant
            || depth + 2 > NESTING_LIMIT
            || std::mem::discriminant(&self.value) != std::mem::discriminant(&value)
        {
            return false;
        }
        self.value = value;
        true
    }
}

/// A collection can drop a host handle that calls back into U. Project
/// the active VM depth for that callback and restore it before resuming.
#[inline]
fn poll(session: &Session, depth: usize) -> Depth<'_> {
    let guard = Depth(&session.depth, session.depth.replace(depth));
    session.heap.safepoint();
    guard
}

#[cold]
fn recheck_index(session: &Session, source: &Source, op: &Op<'_>, n: i64) -> VmResult<Scalar> {
    let Op::Next(_, _, _, _, span) = op else {
        unreachable!("range binding")
    };
    let input = Value::Int(n);
    let hint = session.binding_type(source, span, &input);
    let value = source.at(span, session.narrow(hint.as_ref(), input))?;
    Ok(scalar(&value))
}

impl Machine {
    #[inline(never)]
    pub(super) fn hot(
        &mut self,
        code: &ProgramCode<'_>,
        session: &Session,
        source: &Source,
    ) -> VmResult<()> {
        let mut pc = self.pc;
        let mut scratch = [Scalar::Unit; pure::REGISTERS];
        'activation: loop {
            let slots = &mut self.locals[self.active.locals..];
            let stack = &mut self.operands;
            while let Some(instruction) = code.fast.get(pc) {
                match instruction.0 {
                    Step::Stop => break,
                    Step::Load(r) => stack.push(r.read(slots, &self.globals)),
                    Step::Literal(v) => stack.push(v),
                    Step::Direct {
                        ref plan,
                        resume,
                        store,
                    } => {
                        let start = stack.len() - plan.pending;
                        let Some(value) = plan.evaluate(
                            |a| Input::Read(a).read(slots, &self.globals, stack),
                            &stack[start..],
                            &mut scratch,
                            self.active.depth,
                        ) else {
                            break;
                        };
                        if let Some(store) = store {
                            if !store.apply(value, self.active.depth, slots, &mut self.globals) {
                                break;
                            }
                        } else {
                            stack.truncate(start);
                            stack.push(value);
                        }
                        pc = resume as usize;
                        continue;
                    }
                    Step::Call => {
                        let Op::Call(id, ref args, depth, _) = code.ops[pc] else {
                            unreachable!("call")
                        };
                        let fun = &code.functions[id];
                        let start = stack.len() - args.len();
                        if let Some(inline) = &fun.inline
                            && let Some(value) = inline.evaluate(
                                &fun.params,
                                fun.result,
                                |i| Some(stack[start + args[i].input]),
                                &mut scratch,
                                self.active.depth + depth,
                            )
                        {
                            stack.truncate(start);
                            stack.push(value);
                            pc += 1;
                            continue;
                        }
                        self.pc = pc + 1;
                        self.call(fun, args, depth, source)?;
                        pc = self.pc;
                        continue 'activation;
                    }
                    Step::Return(input, at) => {
                        let value = input.read(slots, &self.globals, stack);
                        self.leave(value, source, code, at)?;
                        pc = self.pc;
                        continue 'activation;
                    }
                    Step::Depth(max) => {
                        if self.active.depth + max > NESTING_LIMIT {
                            break;
                        }
                    }
                    Step::Safepoint(d) => {
                        let _depth = poll(session, self.active.depth + d);
                    }
                    Step::Next(i, body, to, guard, d, ref batch) => {
                        let changed = || {
                            self.revision.as_ref().is_some_and(|saved| {
                                !Rc::ptr_eq(saved, &session.config.borrow().inferred_revision)
                            })
                        };
                        if let Some(plan) = batch
                            && !changed()
                            && let Some(resume) = plan.prefix(
                                session,
                                self.active.depth,
                                slots,
                                &mut self.globals,
                                self.ranges.last_mut().expect("active range"),
                                &mut scratch,
                            )
                        {
                            match resume {
                                fold::Resume::Header => {}
                                fold::Resume::End => pc = to,
                                fold::Resume::Item(n) => {
                                    slots[i] = Slot {
                                        value: Scalar::Int(n),
                                        guard,
                                        constant: false,
                                    };
                                    pc = body;
                                }
                            }
                            continue;
                        }
                        let _depth = poll(session, self.active.depth + usize::from(d));
                        if let Some(n) = self
                            .ranges
                            .last_mut()
                            .expect("active range")
                            .advance_range()
                        {
                            let value = if changed() {
                                recheck_index(session, source, &code.ops[body - 1], n)?
                            } else {
                                Scalar::Int(n)
                            };
                            slots[i] = Slot {
                                value,
                                guard,
                                constant: false,
                            };
                            pc = body;
                        } else {
                            pc = to;
                        }
                        continue;
                    }
                    Step::Jump(to) => {
                        pc = to;
                        continue;
                    }
                    Step::Drop => {
                        stack.pop();
                    }
                    Step::Store(update, right, resume) => {
                        let rhs = right.get(slots, &self.globals, stack);
                        if !update.apply(rhs, self.active.depth, slots, &mut self.globals) {
                            break;
                        }
                        pc = resume as usize;
                        continue;
                    }
                    Step::Compute(lhs, op, rhs, output) => {
                        let a = lhs.get(slots, &self.globals, stack);
                        let b = rhs.get(slots, &self.globals, stack);
                        let Some(value) = op.apply(a, b) else {
                            break;
                        };
                        let used = match lhs {
                            Operand::Top => 1,
                            Operand::Previous => 2,
                            _ => 0,
                        };
                        match output {
                            Output::Call(mut entry) => {
                                if self.active.depth + usize::from(entry.required) > NESTING_LIMIT {
                                    break;
                                }
                                let Some(value) = entry.parameter.accept(value) else {
                                    break;
                                };
                                let depth = self.active.depth + usize::from(entry.relative);
                                if let Some(result) = entry.early_return(code, value, depth) {
                                    stack.truncate(stack.len() - used);
                                    stack.push(result);
                                    pc = entry.resume as usize;
                                    continue;
                                }
                                let next = Activation {
                                    depth,
                                    locals: self.locals.len(),
                                    operands: stack.len() - used,
                                    ranges: self.ranges.len(),
                                };
                                self.locals.push(Slot {
                                    value,
                                    guard: entry.parameter,
                                    constant: false,
                                });
                                self.enter(
                                    next,
                                    entry.result,
                                    entry.resume as usize,
                                    entry.start as usize,
                                );
                                pc = self.pc;
                                continue 'activation;
                            }
                            Output::Return(at) => {
                                self.leave(value, source, code, at as usize)?;
                                pc = self.pc;
                                continue 'activation;
                            }
                            Output::Push => {
                                stack.truncate(stack.len() - used);
                                stack.push(value);
                            }
                            Output::Store {
                                slot,
                                depth,
                                extra,
                                keep,
                            } => {
                                if !slot.write(slots, &mut self.globals, |dst| {
                                    dst.replace_same(value, self.active.depth + usize::from(depth))
                                }) {
                                    break;
                                }
                                stack.truncate(stack.len() - used);
                                if keep {
                                    stack.push(value);
                                }
                                pc += usize::from(extra);
                            }
                            Output::Compare { exit, branch } => {
                                let Scalar::Bool(test) = value else { break };
                                stack.truncate(stack.len() - used);
                                if !test {
                                    if !branch {
                                        stack.push(value);
                                    }
                                    pc = exit as usize;
                                    continue;
                                }
                                stack.push(b);
                            }
                            Output::Branch(to) => {
                                let Scalar::Bool(test) = value else {
                                    break;
                                };
                                stack.truncate(stack.len() - used);
                                if !test {
                                    pc = to as usize;
                                    continue;
                                }
                                pc += 1;
                            }
                        }
                    }
                }
                pc += 1;
            }
            break;
        }
        self.pc = pc;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_and_recursive_paths_are_selected_and_guarded() {
        let text = r#"
let total = 0
let n = 5
fn add(x: int, y: int) -> int: x + y
fn recurse(x: int) -> int: if x <= 0: 0 else: recurse(x - 1) + 1
total = total + add(n, 2)
recurse(total)
"#;
        let program = u_syntax::parse("calls.u", text).unwrap();
        Interpreter::default()
            .run_frame("calls.u".into(), text.into(), |session, frame| {
                let code = crate::bytecode::scalar::compile(session, &program, frame).unwrap();
                let direct = code
                    .fast
                    .iter()
                    .find_map(|s| match &s.0 {
                        Step::Direct {
                            plan,
                            store: Some(_),
                            ..
                        } => Some(plan),
                        _ => None,
                    })
                    .expect("direct call feeding an assignment");
                let evaluate = |input, depth| {
                    direct.evaluate(|_| input, &[], &mut [Scalar::Unit; pure::REGISTERS], depth)
                };
                assert!(matches!(evaluate(Scalar::Int(5), 0), Some(Scalar::Int(7))));
                assert!(evaluate(Scalar::Int(i64::MAX), 0).is_none());
                assert!(evaluate(Scalar::Bool(true), 0).is_none());
                assert!(evaluate(Scalar::Int(5), NESTING_LIMIT).is_none());
                let mut entry = code
                    .fast
                    .iter()
                    .find_map(|s| match s.0 {
                        Step::Compute(_, _, _, Output::Call(entry)) => Some(entry),
                        _ => None,
                    })
                    .expect("computed argument leading to a recursive call");
                let start = entry.start;
                let depth = usize::from(entry.relative);
                assert!(matches!(
                    entry.early_return(&code, Scalar::Int(0), depth),
                    Some(Scalar::Int(0))
                ));
                assert_eq!(entry.start, start);
                assert!(
                    entry
                        .early_return(&code, Scalar::Int(1), NESTING_LIMIT)
                        .is_none()
                );
                assert_eq!(entry.start, start);
                assert!(entry.early_return(&code, Scalar::Int(1), depth).is_none());
                assert_ne!(entry.start, start);
                assert!(
                    code.fast
                        .iter()
                        .any(|s| matches!(s.0, Step::Compute(_, _, _, Output::Return(_))))
                );
                Ok(Value::Unit)
            })
            .unwrap();
    }
}
