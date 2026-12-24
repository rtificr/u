use super::*;

pub(super) mod hot;
pub(super) mod pure;

// Successful scalar operations should not carry space for the evaluator's
// full return-value signal. This allocation occurs only on an error path.
type VmResult<T> = Result<T, Box<Signal>>;

#[derive(Clone, Copy)]
struct Slot {
    value: Scalar,
    guard: Guard,
    constant: bool,
}

impl Slot {
    fn commit(&self, cell: &CellRef) {
        // A scalar cannot create a reference cycle or run a finalizer.
        // Write through immediately: a later error must not roll back
        // earlier stores, and exported functions share this very cell.
        match (&mut cell.borrow_mut().value, self.value) {
            (Value::Int(dst), Scalar::Int(v)) => *dst = v,
            (Value::Float(dst), Scalar::Float(v)) => *dst = v,
            (Value::Bool(dst), Scalar::Bool(v)) => *dst = v,
            (dst, value) => *dst = value.value(),
        }
    }

    const EMPTY: Self = Self {
        value: Scalar::Unit,
        guard: Guard::Untyped,
        constant: false,
    };

    #[inline(always)]
    fn store(
        &mut self,
        value: Scalar,
        depth: usize,
        source: &Source,
        span: &Span,
    ) -> VmResult<Scalar> {
        if self.constant {
            return Err(fail(source, span, "cannot reassign constant"));
        }
        self.value = self.guard.convert(value, depth, source, span)?;
        Ok(self.value)
    }
}

#[cold]
fn fail(source: &Source, span: &Span, message: &str) -> Box<Signal> {
    Box::new(source.error(span, message))
}

#[cold]
fn wrong_type(s: &Source, span: &Span, expected: &str, value: Scalar) -> Signal {
    s.error(
        span,
        format!("expected {expected}, found {}", value.value().kind()),
    )
}

fn scalar(v: &Value) -> Scalar {
    match v {
        Value::Int(i) => Scalar::Int(*i),
        Value::Float(f) => Scalar::Float(*f),
        Value::Bool(b) => Scalar::Bool(*b),
        Value::Unit => Scalar::Unit,
        _ => unreachable!("non-scalar result in a closed scalar program"),
    }
}

#[inline]
fn check_depth(depth: usize, source: &Source, span: &Span) -> VmResult<()> {
    if depth > NESTING_LIMIT {
        return Err(fail(source, span, "U evaluation nesting limit exceeded"));
    }
    Ok(())
}

impl Guard {
    #[inline]
    pub(super) fn accept(self, value: Scalar) -> Option<Scalar> {
        match (self, value) {
            (Self::Int, Scalar::Int(_))
            | (Self::Float, Scalar::Float(_))
            | (Self::Bool, Scalar::Bool(_))
            | (Self::Unit, Scalar::Unit)
            | (Self::Any, _) => Some(value),
            (Self::Float, Scalar::Int(i)) => Some(Scalar::Float(i as f64)),
            _ => None,
        }
    }

    #[inline(always)]
    fn convert(
        self,
        value: Scalar,
        depth: usize,
        source: &Source,
        span: &Span,
    ) -> VmResult<Scalar> {
        if matches!(self, Self::Untyped) {
            return Ok(value);
        }
        // Session::coerce_in charges two additional evaluator levels.
        check_depth(depth + 2, source, span)?;
        if let Some(value) = self.accept(value) {
            return Ok(value);
        }
        let expected = match self {
            Self::Unit => "()",
            Self::Int => "int",
            Self::Float => "float",
            Self::Bool => "bool",
            _ => unreachable!("resolved scalar storage"),
        };
        Err(Box::new(wrong_type(source, span, expected, value)))
    }
}

#[derive(Default, Clone, Copy)]
struct Activation {
    locals: usize,
    operands: usize,
    ranges: usize,
    depth: usize,
}

struct Call {
    caller: Activation,
    result: Guard,
    resume: usize,
}

struct Machine {
    operands: Vec<Scalar>,
    locals: Vec<Slot>,
    globals: Vec<(Slot, CellRef)>,
    ranges: Vec<NativeIterator>,
    calls: Vec<Call>,
    active: Activation,
    revision: Option<Rc<()>>,
    pc: usize,
}

impl ProgramCode<'static> {
    pub(super) fn run_leaf(
        &self,
        session: &Session,
        fun: &Function,
        params: &[Guard],
        result: Guard,
        input: impl Fn(usize) -> Option<Scalar>,
    ) -> Option<Outcome<Value>> {
        let depth = session.depth.get();
        if depth + 2 > NESTING_LIMIT {
            return None;
        }
        let mut locals = Vec::with_capacity(self.locals);
        for (i, &guard) in params.iter().enumerate() {
            locals.push(Slot {
                value: guard.accept(input(i)?)?,
                guard,
                constant: false,
            });
        }
        locals.resize(self.locals, Slot::EMPTY);
        let mut machine = Machine {
            operands: Vec::new(),
            locals,
            globals: Vec::new(),
            ranges: Vec::new(),
            // Return through the VM's regular checked function epilogue.
            calls: vec![Call {
                caller: Activation::default(),
                result,
                resume: self.ops.len(),
            }],
            revision: Some(session.config.borrow().inferred_revision.clone()),
            active: Activation {
                depth,
                ..Activation::default()
            },
            pc: 0,
        };
        let frame = Frame::scoped(fun.env.clone(), &fun.source);
        // Past this point only a result or diagnostic may leave the VM.
        // In particular, a safepoint or checked failure is never replayed.
        Some(machine.run(self, session, &frame).map_err(|signal| *signal))
    }
}

impl<'a> ProgramCode<'a> {
    pub(in crate::bytecode) fn run(&self, session: &Session, frame: &Frame) -> Outcome<Value> {
        let mut machine = Machine {
            operands: Vec::new(),
            locals: vec![Slot::EMPTY; self.locals],
            globals: Vec::new(),
            ranges: Vec::new(),
            calls: Vec::new(),
            revision: None,
            active: Activation {
                depth: session.depth.get(),
                ..Activation::default()
            },
            pc: 0,
        };
        machine.run(self, session, frame).map_err(|signal| {
            let mut err = *signal;
            for call in machine.calls.iter().rev().take(8) {
                let Op::Call(id, _, _, span) = self.ops[call.resume - 1] else {
                    unreachable!("call site")
                };
                let name = self.functions[id].name;
                err = err.via(&frame.source, span, format!("called `{name}` here"));
            }
            err
        })
    }
}

impl Machine {
    #[inline]
    fn pop(&mut self) -> Scalar {
        self.operands.pop().expect("compiled operand")
    }

    #[inline]
    fn input(&mut self, operand: Input) -> Scalar {
        match operand {
            Input::Temporary => self.pop(),
            Input::Read(slot) => self.load(slot),
            Input::Literal(value) => value,
        }
    }

    #[inline]
    fn load(&self, address: Address) -> Scalar {
        match address {
            Address::Local(i) => self.locals[self.active.locals + i].value,
            Address::Global(i) => self.globals[i].0.value,
        }
    }

    #[inline(always)]
    fn store(
        &mut self,
        address: Address,
        value: Scalar,
        depth: usize,
        s: &Source,
        span: &Span,
    ) -> VmResult<Scalar> {
        let depth = self.active.depth + depth;
        match address {
            Address::Local(i) => self.locals[self.active.locals + i].store(value, depth, s, span),
            Address::Global(i) => self.global(i, value, depth, s, span),
        }
    }

    fn global(
        &mut self,
        i: usize,
        value: Scalar,
        depth: usize,
        s: &Source,
        span: &Span,
    ) -> VmResult<Scalar> {
        let (slot, cell) = &mut self.globals[i];
        let stored = slot.store(value, depth, s, span)?;
        slot.commit(cell);
        Ok(stored)
    }

    fn publish(&mut self, item: &Stmt, session: &Session, frame: &Frame) -> VmResult<()> {
        if let Stmt::Let { name, .. } = item {
            session.store(item, frame, self.pop().value())?;
            let cell = frame.env.binding(name).expect("published variable");
            let slot = {
                let binding = cell.borrow();
                let guard = match &binding.annotation {
                    Some(hint) => Guard::for_type(&hint.ty).expect("preflight scalar type"),
                    None => Guard::Untyped,
                };
                Slot {
                    guard,
                    value: scalar(&binding.value),
                    constant: binding.constant,
                }
            };
            self.globals.push((slot, cell));
        } else {
            // Preserve callable identity, lexical captures and export behavior
            // for the rest of the session, even after a script traps.
            session.items(std::slice::from_ref(item), frame)?;
        }
        self.operands.push(Scalar::Unit);
        Ok(())
    }

    #[inline(always)]
    fn call(
        &mut self,
        fun: &FunctionCode<'_>,
        args: &[BoundArg<'_>],
        relative: usize,
        source: &Source,
    ) -> VmResult<()> {
        let next = Activation {
            depth: self.active.depth + relative,
            locals: self.locals.len(),
            operands: self.operands.len() - args.len(),
            ranges: self.ranges.len(),
        };
        // Evaluate every argument first, then bind in parameter order. A
        // failing argument conversion belongs to the caller's diagnostic.
        for (i, &guard) in fun.params.iter().enumerate() {
            let value = guard.convert(
                self.operands[next.operands + args[i].input],
                next.depth,
                source,
                args[i].span,
            )?;
            self.locals.push(Slot {
                value,
                guard,
                constant: false,
            });
        }
        if fun.locals > args.len() {
            self.locals.resize(next.locals + fun.locals, Slot::EMPTY);
        }
        self.enter(next, fun.result, self.pc, fun.start);
        Ok(())
    }

    #[inline(always)]
    fn enter(&mut self, next: Activation, result: Guard, resume: usize, start: usize) {
        self.operands.truncate(next.operands);
        self.calls.push(Call {
            caller: self.active,
            result,
            resume,
        });
        self.active = next;
        self.pc = start;
    }

    #[inline(always)]
    fn leave(
        &mut self,
        value: Scalar,
        source: &Source,
        code: &ProgramCode<'_>,
        at: usize,
    ) -> VmResult<()> {
        let call = self.calls.last().expect("compiled function return");
        let result = call.result;
        let value = match result {
            Guard::Unit => Scalar::Unit,
            _ if self.active.depth + 2 <= NESTING_LIMIT
                && let Some(v) = result.accept(value) =>
            {
                v
            }
            _ => {
                // Consult the original span only on a guard miss, before
                // discarding the activation that owns the return.
                let Op::Return(ref span) = code.ops[at] else {
                    unreachable!("return")
                };
                result.convert(value, self.active.depth, source, span)?
            }
        };
        self.locals.truncate(self.active.locals);
        self.operands.truncate(self.active.operands);
        if self.ranges.len() != self.active.ranges {
            self.ranges.truncate(self.active.ranges);
        }
        self.active = call.caller;
        self.pc = call.resume;
        self.calls.pop();
        self.operands.push(value);
        Ok(())
    }

    // Dispatch the common producer/consumer pairs together. A jump to the
    // second instruction still sees its ordinary single-instruction behavior.
    #[inline]
    fn result(&mut self, code: &ProgramCode<'_>, value: Scalar) {
        if matches!(code.ops.get(self.pc), Some(Op::Drop(1))) {
            self.pc += 1;
        } else {
            self.operands.push(value);
        }
    }

    #[inline]
    fn condition(
        &mut self,
        value: Scalar,
        to: usize,
        source: &Source,
        span: &Span,
    ) -> VmResult<()> {
        match value {
            Scalar::Bool(false) => self.pc = to,
            Scalar::Bool(true) => (),
            _ => return Err(Box::new(source.error(span, "condition must be bool"))),
        }
        Ok(())
    }

    fn intrinsic(
        &mut self,
        link: Builtin,
        count: usize,
        session: &Session,
        s: &Source,
        span: &Span,
    ) -> VmResult<()> {
        let args: Vec<_> = self
            .operands
            .drain(self.operands.len() - count..)
            .map(Scalar::value)
            .collect();
        let value = link.invoke(CallArgs::positional(args), session, s, span)?;
        if link == Builtin::Range {
            // This is a direct call to the preflighted range builtin.
            // Its freshly allocated iterator has never escaped.
            let Value::Iterator(cursor) = value else {
                unreachable!("range result")
            };
            let Some(cursor) = Rc::into_inner(cursor) else {
                unreachable!("fresh range")
            };
            self.ranges.push(cursor.into_inner());
        } else {
            self.operands.push(scalar(&value));
        }
        Ok(())
    }

    fn run(&mut self, code: &ProgramCode<'_>, session: &Session, frame: &Frame) -> VmResult<Value> {
        let s = &frame.source;
        while self.pc < code.ops.len() {
            if code.fast[self.pc].available() {
                self.hot(code, session, s)?;
            }
            let Some(op_site) = code.ops.get(self.pc) else {
                break;
            };
            self.pc += 1;
            match *op_site {
                Op::Constant(value) => self.operands.push(value),
                Op::Jump(_) | Op::Safepoint(_) | Op::Next(..) | Op::Call(..) | Op::Return(_) => {
                    unreachable!("handled by compact dispatch")
                }
                Op::Load(address) => self.operands.push(self.load(address)),
                Op::Drop(n) => self.operands.truncate(self.operands.len() - n),
                Op::Depth(max, start) => {
                    if self.active.depth + max > NESTING_LIMIT {
                        for &(depth, ref span) in &code.checks[start..] {
                            check_depth(self.active.depth + depth, s, span)?;
                        }
                        unreachable!("a grouped depth guard has a failing site")
                    }
                }
                Op::Lazy(skip, to) => {
                    if matches!(self.operands.last(), Some(Scalar::Bool(b)) if *b == skip) {
                        self.pc = to;
                    }
                }
                Op::False(to, ref span) => {
                    let value = self.pop();
                    self.condition(value, to, s, span)?;
                }
                Op::Unary(op, ref span) => {
                    let value = session.unary(op, self.pop().value(), s, span)?;
                    self.operands.push(scalar(&value));
                }
                Op::Binary(op, pair, ref span) | Op::Compare(op, pair, ref span, _) => {
                    let (a, b) = if let Inputs::Pair(index) = pair {
                        let (a, b) = code.operands[index];
                        (self.input(a), self.input(b))
                    } else {
                        let b = self.pop();
                        (self.pop(), b)
                    };
                    let value = match op.apply(a, b) {
                        Some(result) => result,
                        None => scalar(&session.binary(a.value(), op.op, b.value(), s, span)?),
                    };
                    if let Op::Compare(_, _, _, to) = *op_site {
                        if matches!(value, Scalar::Bool(true)) {
                            self.operands.push(b);
                        } else {
                            self.operands.push(value);
                            self.pc = to;
                        }
                        continue;
                    }
                    match code.ops.get(self.pc) {
                        Some(&Op::False(to, ref condition)) => {
                            self.pc += 1;
                            self.condition(value, to, s, condition)?;
                        }
                        Some(&Op::Assign(address, relative, ref assignment)) => {
                            self.pc += 1;
                            let stored = self.store(address, value, relative, s, assignment)?;
                            self.result(code, stored);
                        }
                        _ => self.operands.push(value),
                    }
                }
                Op::Check(name, public, span) => {
                    frame.public(public, span)?;
                    frame.ensure_new(name, span)?;
                }
                Op::Publish(item) => self.publish(item, session, frame)?,
                Op::Define(i, guard, constant, relative, ref span) => {
                    let value = self.pop();
                    let guard = match (guard, value) {
                        (Guard::Infer, Scalar::Float(_)) => Guard::Float,
                        (Guard::Infer, _) => Guard::Untyped,
                        _ => guard,
                    };
                    let value = guard.convert(value, self.active.depth + relative, s, span)?;
                    self.locals[self.active.locals + i] = Slot {
                        value,
                        guard,
                        constant,
                    };
                    self.operands.push(Scalar::Unit);
                }
                Op::Assign(address, relative, ref span) => {
                    let value = self.pop();
                    let stored = self.store(address, value, relative, s, span)?;
                    self.result(code, stored);
                }
                Op::Update(address, op, relative, ref span) => {
                    let old = self.load(address);
                    let value = match op.apply(old, Scalar::Int(1)) {
                        Some(result) => result,
                        None if matches!(old, Scalar::Int(_) | Scalar::Float(_)) => {
                            scalar(&session.binary(old.value(), op.op, Value::Int(1), s, span)?)
                        }
                        None => return Err(Box::new(s.error(span, "updates require a number"))),
                    };
                    self.store(address, value, relative, s, span)?;
                    self.result(code, old);
                }
                Op::Intrinsic(link, count, ref span) => {
                    self.intrinsic(link, count, session, s, span)?;
                }
                Op::EndRange => {
                    self.ranges.pop();
                    self.operands.push(Scalar::Unit);
                }
            }
        }
        debug_assert_eq!(self.operands.len(), 1);
        Ok(self.pop().value())
    }
}
