//! Keep exception identity across Python callbacks, U exception handlers,
//! and Python context managers. Runtime errors otherwise cross the neutral host
//! boundary as text. Only active scopes retain an exception or its traceback.
use crate::{format_error, python_support_module};
use pyo3::{exceptions::PyRuntimeError, prelude::*};
use std::cell::RefCell;
use u_runtime::{Value, foreign::ExceptionScope};

struct Failure {
    diagnostic: String,
    exception: PyErr,
}

struct Manager {
    owner: usize,
    exit: Py<PyAny>,
}

#[derive(Default)]
struct Boundary {
    returns_to_python: bool,
    manager: Option<Manager>,
    failure: Option<Failure>,
}

thread_local! {
    static STACK: RefCell<Vec<Boundary>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn active() -> bool {
    !STACK.with_borrow(Vec::is_empty)
}

/// Only a direct Python return can leave rendering the traceback to the
/// caller. A U handler or manager might propagate a diagnostic to the CLI.
pub(super) fn returns_to_python() -> bool {
    STACK.with_borrow(|stack| stack.last().is_some_and(|frame| frame.returns_to_python))
}

pub(super) fn remember(error: PyErr, diagnostic: &str) {
    // Never drop Python references while the stack is borrowed. A finalizer
    // can itself enter U.
    if active() {
        let failure = Failure {
            diagnostic: diagnostic.to_owned(),
            exception: error,
        };
        let _previous = STACK.with_borrow_mut(|stack| {
            stack
                .last_mut()
                .expect("checked active scope")
                .failure
                .replace(failure)
        });
    }
}

fn matching(failure: Option<Failure>, message: &str, callback: bool) -> Option<PyErr> {
    let failure = failure?;
    let suffix = message.strip_prefix(&failure.diagnostic)?;
    if suffix.is_empty() {
        return Some(failure.exception);
    }
    if !callback {
        return None;
    }
    // CallbackHost appends the U source location to a propagated diagnostic.
    // U handlers and context managers match the original message only.
    let location = suffix.strip_prefix(" (")?.strip_suffix(')')?;
    let (file, line) = location.rsplit_once(':')?;
    crate::host::note(&failure.exception, file, line.parse().ok()?);
    Some(failure.exception)
}

// Pushing and dismissing an empty scope must never initialize Python.
// A callback and a protected U block both consume their own failures.
pub(super) struct Scope(usize);

impl Scope {
    pub(super) fn push() -> Self {
        Self::with_boundary(Boundary::default())
    }

    fn with_boundary(boundary: Boundary) -> Self {
        STACK.with_borrow_mut(|stack| {
            let scope = Self(stack.len());
            stack.push(boundary);
            scope
        })
    }

    fn take_failure(&self) -> Option<Failure> {
        STACK.with_borrow_mut(|stack| {
            if stack.len() != self.0 + 1 {
                return None;
            }
            stack.last_mut()?.failure.take()
        })
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        while STACK.with_borrow(Vec::len) > self.0 {
            let _removed = STACK.with_borrow_mut(Vec::pop);
        }
    }
}

impl ExceptionScope for Scope {
    fn finish(self: Box<Self>, diagnostic: Option<&str>) -> Option<Value> {
        let failure = self.take_failure();
        drop(self);
        let error = matching(failure, diagnostic?, false)?;
        Some(Python::attach(|py| {
            // into_value associates the traceback with the existing instance.
            crate::opaque(error.into_value(py).into_bound(py).into_any())
        }))
    }
}

pub(super) fn callback<T>(run: impl FnOnce() -> Result<T, String>) -> PyResult<T> {
    protect(run, |message| (message.as_str(), None), crate::host::error)
}

pub(super) fn protect<T, E>(
    run: impl FnOnce() -> Result<T, E>,
    diagnostic: impl FnOnce(&E) -> (&str, Option<(&str, usize)>),
    render: impl FnOnce(E) -> PyErr,
) -> PyResult<T> {
    let scope = Scope::with_boundary(Boundary {
        returns_to_python: true,
        ..Boundary::default()
    });
    run().map_err(|reason| {
        let (message, location) = diagnostic(&reason);
        let Some(error) = matching(scope.take_failure(), message, true) else {
            return render(reason);
        };
        if let Some((file, line)) = location {
            crate::host::note(&error, file, line);
        }
        error
    })
}

pub(super) fn enter<'py>(manager: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let pair = python_support_module(manager.py())?.call_method1("_enter_manager", (manager,))?;
    let value = pair.get_item(0)?;
    let exit = pair.get_item(1)?.unbind();
    let owner = manager.as_ptr() as usize;
    STACK.with_borrow_mut(|stack| {
        stack.push(Boundary {
            manager: Some(Manager { owner, exit }),
            ..Boundary::default()
        });
    });
    Ok(value)
}

pub(super) fn exit(manager: &Bound<'_, PyAny>, message: Option<&str>) -> Result<bool, String> {
    let py = manager.py();
    let owner = manager.as_ptr() as usize;
    let Some(Boundary {
        manager: Some(scope),
        failure,
        ..
    }) = STACK.with_borrow_mut(|stack| {
        if stack.last()?.manager.as_ref()?.owner != owner {
            return None;
        }
        stack.pop()
    })
    else {
        return Err("Python context managers must exit in reverse entry order".into());
    };
    let exit = scope.exit.bind(py);
    let Some(message) = message else {
        exit.call1((py.None(), py.None(), py.None()))
            .map_err(format_error)?;
        return Ok(false);
    };
    let original = matching(failure, message, false);
    let native = original.is_none();
    let error = original.unwrap_or_else(|| PyRuntimeError::new_err(message.to_owned()));
    let suppressed = exit
        .call1((error.get_type(py), error.value(py), error.traceback(py)))
        .and_then(|result| result.is_truthy())
        .map_err(format_error)?;
    // Only a Python-originated failure may enter a typed U except clause.
    // The temporary RuntimeError for a native U failure is private to __exit__.
    if !suppressed && !native {
        crate::record_script_exit(py, &error, message);
        remember(error, message);
    }
    Ok(suppressed)
}
