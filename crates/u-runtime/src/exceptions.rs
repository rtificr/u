//! Recoverable runtime failures. Lexical control flow never enters an
//! exception handler, but a finally block runs on every exit path.
use super::*;
use foreign::ExceptionHandler;
use u_syntax::ExceptClause;

pub(super) struct Caught {
    reason: Box<RuntimeError>,
    /// Python exceptions keep their original object and traceback. A native
    /// U failure carries its message without involving a host interpreter.
    exception: Option<Value>,
}

struct Protected {
    result: Outcome<Value>,
    exception: Option<Value>,
}

impl Protected {
    // Only hold a host guard across the operation it protects. A nested
    // callback or a cleanup block may raise and suppress a different error.
    fn run(backend: Option<&dyn ExceptionHandler>, op: impl FnOnce() -> Outcome<Value>) -> Self {
        let guard = backend.map(ExceptionHandler::enter);
        let result = op();
        let diagnostic = match &result {
            Err(Signal::Error(err)) => Some(err.message.as_str()),
            _ => None,
        };
        let exception = guard.and_then(|guard| guard.finish(diagnostic));
        Self { result, exception }
    }

    // A host may need to stay attached to the same thread state for the
    // whole handler. Keep the outcome and all control transfers in U.
    fn handling(
        backend: Option<&dyn ExceptionHandler>,
        active: Option<(&Value, &RuntimeError)>,
        op: impl FnOnce() -> Outcome<Value>,
    ) -> Self {
        let (Some(adapter), Some((active, reason))) = (backend, active) else {
            return Self::run(backend, op);
        };
        let mut result = None;
        adapter.handling(active, Box::new(|| result = Some(Self::run(backend, op))));
        let mut block = result.expect("exception handler must run its body");
        // A replacement can retain the original location without formatting
        // the host object again. A bare rethrow already has this location.
        if let Err(Signal::Error(error)) = &mut block.result
            && (!Arc::ptr_eq(&error.src, &reason.src) || error.span != reason.span)
            && !reason.src.inner().is_empty()
            && error.trace.len() < 8
        {
            let summary = reason.message.lines().next().unwrap_or_default();
            error.trace.push(CallSite {
                description: format!("while handling: {summary}"),
                src: reason.src.clone(),
                span: reason.span,
            });
        }
        block
    }

    fn active(&self) -> Option<(&Value, &RuntimeError)> {
        match &self.result {
            Err(Signal::Error(error)) => Some((self.exception.as_ref()?, error)),
            _ => None,
        }
    }

    fn propagate(self, backend: Option<&dyn ExceptionHandler>) -> Outcome<Value> {
        if let (Some(handler), Some(exception), Err(Signal::Error(error))) =
            (backend, &self.exception, &self.result)
        {
            handler.restore(exception, &error.message);
        }
        self.result
    }
}

impl Caught {
    fn rethrow(&self, backend: Option<&dyn ExceptionHandler>) -> Signal {
        if let (Some(handler), Some(exception)) = (backend, &self.exception) {
            handler.restore(exception, &self.reason.message);
        }
        Signal::Error(self.reason.clone())
    }
}

impl Session {
    /// Catch an end-of-input signal only from the supplier. A comparison
    /// or truth conversion that raises it is an ordinary callback failure.
    pub(super) fn supply(
        &self,
        function: &Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Option<Value>> {
        let adapter = self.config.borrow().exceptions.clone();
        let backend = adapter.as_deref();
        let outcome = Protected::run(backend, || {
            self.call(function.clone(), CallArgs::default(), s, span, None)
        });
        if let (Some(handler), Some((exception, _))) = (backend, outcome.active())
            && handler.is_iteration_end(exception)
        {
            return Ok(None);
        }
        outcome.propagate(backend).map(Some)
    }

    pub(super) fn raise(&self, value: Option<&Expr>, frame: &Frame, span: &Span) -> Outcome<Value> {
        let handler = self.config.borrow().exceptions.clone();
        let s = &frame.source;
        let Some(value) = value else {
            return Err(match &frame.caught {
                Some(active) => active.rethrow(handler.as_deref()),
                None => s.error(span, "bare raise requires an active exception handler"),
            });
        };
        let exception = self.eval(value, frame)?;
        let message = match (&exception, handler.as_deref()) {
            (Value::Str(text), _) => text.clone(),
            (Value::Foreign(_), Some(handler)) => s.at(span, handler.raise(&exception))?,
            _ => return Err(s.error(&value.span, "raise expects a string or a host exception")),
        };
        Err(s.error(span, message))
    }

    pub(super) fn try_expression(
        &self,
        body: &Expr,
        handlers: &[ExceptClause],
        finally: Option<&Expr>,
        frame: &Frame,
    ) -> Outcome<Value> {
        // Detach before executing any U or host code.
        let adapter = self.config.borrow().exceptions.clone();
        let backend = adapter.as_deref();
        let original = Protected::run(backend, || self.eval(body, frame));
        let outcome = match original {
            Protected {
                result: Err(Signal::Error(reason)),
                exception,
            } if !handlers.is_empty() => {
                let caught = Rc::new(Caught { reason, exception });
                let active = caught
                    .exception
                    .as_ref()
                    .map(|value| (value, caught.reason.as_ref()));
                Protected::handling(backend, active, || {
                    self.handle_exception(backend, caught.clone(), handlers, frame)
                })
            }
            other => other,
        };
        if let Some(cleanup) = finally {
            let exit = Protected::handling(backend, outcome.active(), || self.eval(cleanup, frame));
            if exit.result.is_err() {
                // A failure or a control transfer from finally supersedes
                // the earlier outcome, including a pending return.
                return exit.propagate(backend);
            }
        }
        outcome.propagate(backend)
    }

    fn handle_exception(
        &self,
        backend: Option<&dyn ExceptionHandler>,
        caught: Rc<Caught>,
        handlers: &[ExceptClause],
        frame: &Frame,
    ) -> Outcome<Value> {
        let s = &frame.source;
        let error = caught
            .exception
            .clone()
            .unwrap_or_else(|| Value::Str(caught.reason.message.clone()));
        for arm in handlers {
            if let Some(selector) = &arm.selector {
                let class = self.eval(selector, frame)?;
                let handler = backend.ok_or_else(|| {
                    s.error(&selector.span, "except requires a host exception class")
                })?;
                if !s.at(&selector.span, handler.matches(&error, &class))? {
                    continue;
                }
            }
            let mut scope = frame.child();
            scope.caught = Some(caught);
            if let Some((name, span)) = &arm.binding {
                s.at(span, scope.env.define(name, error, false, None))?;
            }
            return self.eval(&arm.body, &scope);
        }
        Err(caught.rethrow(backend))
    }
}
