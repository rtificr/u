//! Lazy generator functions share U's checked iterator protocol. A function
//! stores one immutable program. A call owns just its live activation, with
//! no suspended Rust stack, borrowed frame, prefetched row or replay.
use super::*;

mod append;
mod lower;
use lower::{Op, Program, Step};

pub(crate) enum Body {
    Ordinary(Expr),
    Generator(Program),
}

impl Body {
    pub(super) fn prepare(
        body: &Expr,
        result: Option<&Type>,
        constructor: bool,
        source: &Source,
    ) -> Outcome<Self> {
        let ExprKind::GeneratorBody(items) = &body.kind else {
            return Ok(Self::Ordinary(body.clone()));
        };
        if constructor {
            return Err(source.error(&body.span, "a constructor cannot be a generator"));
        }
        if !matches!(result, Some(Type::Iterator(_))) {
            return Err(source.error(
                &body.span,
                "generator functions must declare an Iterator<T> result",
            ));
        }
        // Embedders can evaluate a parsed or constructed AST without a
        // checker. Never suspend a protected region or an expression stack.
        u_syntax::validate_generator_body(body)
            .map_err(|(span, message)| source.error(&span, message))?;
        Program::compile(items, &body.span)
            .map(Self::Generator)
            .map_err(|span| source.error(&span, "U evaluation nesting limit exceeded"))
    }

    pub(super) fn span(&self) -> &Span {
        match self {
            Self::Ordinary(expr) => &expr.span,
            Self::Generator(program) => &program.span,
        }
    }
}

struct Loop {
    scopes: usize,
    again: usize,
    done: usize,
    // Only for loops own a cursor. A while loop re-enters its condition
    // from the outside, where its own break/continue are not in scope.
    source: Option<(Value, control::Row)>,
    // Unsupported storage or cursor shapes stay interpreted until the
    // next Open. A pending safepoint or taken branch does not disable it.
    try_appends: bool,
}

pub(crate) struct Cursor {
    pub(super) function: Rc<Function>,
    pub(super) frames: Vec<Frame>,
    loops: Vec<Loop>,
    delegate: Option<Value>,
    pc: usize,
    origin: Option<CallSite>,
}

impl Session {
    pub(super) fn generator(
        &self,
        function: Rc<Function>,
        frame: Frame,
        element: Hint,
        site: &Source,
        span: &Span,
    ) -> Value {
        let origin = (!site.source.inner().is_empty()).then(|| CallSite {
            description: format!("created generator `{}` here", function.name),
            src: site.named(),
            span: site.span(span),
        });
        let activation = Cursor {
            function,
            frames: vec![frame],
            loops: Vec::new(),
            delegate: None,
            pc: 0,
            origin,
        };
        let cursor = Rc::new(RefCell::new(NativeIterator::Checked(Box::new(
            CheckedIterator {
                source: CheckedSource::Function(Box::new(activation)),
                element: Rc::new(element),
            },
        ))));
        self.heap.track(&cursor);
        Value::Iterator(cursor)
    }
}

impl Cursor {
    const RESUME_DEPTH: usize = 3;

    pub(super) fn sources(&self) -> impl Iterator<Item = &Value> {
        self.loops
            .iter()
            .filter_map(|active| active.source.as_ref().map(|(cursor, _)| cursor))
            .chain(self.delegate.iter())
    }

    /// A successful delegated yield leaves the program counter on the same
    /// step. A pure pull can reuse that state, but must allow for both the
    /// suspended call and the depth of the statement that is resuming.
    pub(super) fn open_delegate(&self) -> Option<(&Value, usize)> {
        let delegate = self.delegate.as_ref()?;
        let Body::Generator(program) = &self.function.body else {
            return None;
        };
        let step = program.steps.get(self.pc)?;
        debug_assert!(matches!(step.op, Op::Delegate(_)));
        Some((delegate, Self::RESUME_DEPTH + step.depth))
    }

    pub(super) fn resume(
        &mut self,
        session: &Session,
        element: &Hint,
        caller: &Source,
        span: &Span,
    ) -> Outcome<Option<Value>> {
        let function = Rc::clone(&self.function);
        let Body::Generator(program) = &function.body else {
            unreachable!("a generator cursor owns a generator function")
        };
        // Delegation can call back into the same module. Count it like an
        // ordinary call and re-check the depth of each resumed statement.
        let _call = caller.at(span, session.reserve_depth(Self::RESUME_DEPTH))?;
        while let Some(step) = program.steps.get(self.pc) {
            let result = self.step(session, &function.source, step, element);
            match result {
                Ok(Some(item)) => return Ok(Some(item)),
                Ok(None) => {}
                Err(Signal::Return(Value::Unit, _)) => return Ok(None),
                Err(Signal::Break(_)) if !self.loops.is_empty() => self.transfer(true),
                Err(Signal::Continue(_)) if !self.loops.is_empty() => self.transfer(false),
                Err(error) => {
                    let mut error = error.boundary(&function.source);
                    if let Signal::Error(report) = &mut error
                        && report.trace.len() < 8
                        && let Some(origin) = self.origin.take()
                    {
                        report.trace.push(origin);
                    }
                    return Err(error.via(
                        caller,
                        span,
                        format!("resumed generator `{}` here", function.name),
                    ));
                }
            }
        }
        Ok(None)
    }

    // Discard all scopes created inside this iteration, even when a
    // transfer came from an ordinary nested expression or match arm.
    fn transfer(&mut self, exit: bool) {
        let active = self.loops.last_mut().expect("loop transfer");
        if !exit && let Some((_, row)) = &mut active.source {
            // Discard inner scopes before checking whether the iteration
            // variable escaped. Reuse only a detached, unobserved frame.
            self.frames.truncate(active.scopes + 1);
            row.release(self.frames.pop().expect("live iteration"));
        } else {
            self.frames.truncate(active.scopes);
        }
        self.pc = if exit { active.done } else { active.again };
        if exit || active.source.is_none() {
            self.loops.pop();
        }
    }

    fn step(
        &mut self,
        session: &Session,
        source: &Source,
        step: &Step,
        element: &Hint,
    ) -> Outcome<Option<Value>> {
        let _depth = source.at(&step.site, session.reserve_depth(step.depth))?;
        let frame = self.frames.last().expect("live function frame");
        self.pc += 1;
        match &step.op {
            Op::Statement(stmt) => {
                session.statement(stmt, frame)?;
            }
            Op::Yield(expr) => {
                let (mut value, span) = match expr {
                    Some(expr) => (session.eval(expr, frame)?, &expr.span),
                    None => (Value::Unit, &step.site),
                };
                // A host may return shared native storage even from a call.
                // A detachment preserves all explicit references and objects.
                value.detach();
                return source
                    .at(span, session.narrow(Some(element), value))
                    .map(Some);
            }
            Op::Delegate(expr) => {
                if self.delegate.is_none() {
                    let input = session.receiver(expr, frame)?;
                    source.at(&expr.span, input.check_depth())?;
                    self.delegate = Some(session.iterate(input, source, &expr.span)?);
                }
                let iter = self.delegate.as_ref().expect("opened delegation");
                if let Some(value) = session.detached_item(iter, source, &expr.span)? {
                    self.pc -= 1;
                    return source
                        .at(&expr.span, session.narrow(Some(element), value))
                        .map(Some);
                }
                self.delegate = None;
            }
            Op::Enter => self.frames.push(frame.child()),
            Op::Leave => {
                self.frames.pop();
            }
            Op::Jump(target) => self.pc = *target,
            Op::Test(condition, otherwise) => {
                if !session.condition(condition, frame)? {
                    self.pc = *otherwise;
                }
            }
            Op::Match(value, arms) => {
                let patterns = arms
                    .iter()
                    .map(|arm| (arm.label.as_str(), arm.bindings.as_slice(), &arm.site));
                let (index, scope) = session.select_arm(value, patterns, frame, &step.site)?;
                self.frames.push(scope);
                self.pc = arms[index].target;
            }
            Op::While(condition, done) => {
                if session.condition(condition, frame)? {
                    session.heap.safepoint();
                    self.loops.push(Loop {
                        source: None,
                        try_appends: false,
                        scopes: self.frames.len(),
                        again: self.pc - 1,
                        done: *done,
                    });
                } else {
                    self.pc = *done;
                }
            }
            Op::Open(input, done) => {
                let value = session.receiver(input, frame)?;
                source.at(&input.span, value.check_depth())?;
                self.loops.push(Loop {
                    try_appends: true,
                    source: Some((
                        session.iterate(value, source, &input.span)?,
                        control::Row::default(),
                    )),
                    scopes: self.frames.len(),
                    again: self.pc,
                    done: *done,
                });
            }
            Op::Next(pattern, appends) => {
                let active = self.loops.last_mut().expect("active for loop");
                let (iter, row) = active.source.as_mut().expect("opened for loop");
                // Completed rows have no live frame. The next ordinary pull
                // owns the first branch, failed guard or pending collection.
                if let Some(plan) = appends
                    && active.try_appends
                {
                    active.try_appends = plan.consume(session, frame, iter).is_some();
                }
                if let Some(item) = session.pull(iter, source, &step.site)? {
                    self.frames.push(row.bind(session, frame, pattern, item)?);
                } else {
                    self.transfer(true);
                }
            }
            Op::Repeat => self.transfer(false),
        }
        Ok(None)
    }
}
