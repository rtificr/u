//! Preserve a raised Python object across U try, except and finally blocks.
use crate::{PythonValue, boundary, format_error, record_script_exit};
use pyo3::{
    exceptions::PyBaseException,
    ffi,
    prelude::*,
    types::{PyTuple, PyType},
};
use u_runtime::{
    Value,
    foreign::{ExceptionHandler, ExceptionScope},
};

/// Install on an interpreter with Python imports. Creating this handler and
/// entering native U try blocks do not start or configure a Python process.
pub struct PythonExceptions;

const SELECTOR: &str = "except requires a Python BaseException class or a tuple of such classes";
const RAISE: &str =
    "raise requires a Python exception instance or class derived from BaseException";

fn object(value: &Value) -> Option<&Py<PyAny>> {
    let Value::Foreign(value) = value else {
        return None;
    };
    Some(&value.as_any().downcast_ref::<PythonValue>()?.object)
}

fn captured(py: Python<'_>, value: &Value) -> Option<PyErr> {
    let instance = object(value)?.bind(py).cast::<PyBaseException>().ok()?;
    Some(PyErr::from_value(instance.clone().into_any()))
}

fn exception_class(candidate: &Bound<'_, PyAny>) -> Result<bool, String> {
    let Ok(class) = candidate.cast::<PyType>() else {
        return Ok(false);
    };
    class
        .is_subclass_of::<PyBaseException>()
        .map_err(format_error)
}

fn matches_class(error: Option<&PyErr>, selector: &Bound<'_, PyAny>) -> Result<bool, String> {
    if !exception_class(selector)? {
        return Err(SELECTOR.into());
    }
    // Python except uses the actual exception hierarchy, without invoking
    // a user-defined metaclass's __instancecheck__.
    Ok(error.is_some_and(|error| error.is_instance(selector.py(), selector)))
}

thread_local! {
    static HANDLING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn handling() -> bool {
    HANDLING.get()
}

/// The handled exception (sys.exception) is separate from the pending
/// error indicator. Keep all three saved references on the same attached
/// thread, including across recursive callbacks and unwinding.
struct Handled<'py> {
    _py: Python<'py>,
    previous: bool,
    kind: *mut ffi::PyObject,
    value: *mut ffi::PyObject,
    traceback: *mut ffi::PyObject,
}

impl<'py> Handled<'py> {
    fn install(exception: &Bound<'py, PyBaseException>) -> Self {
        let mut saved = Self {
            _py: exception.py(),
            previous: HANDLING.replace(true),
            kind: std::ptr::null_mut(),
            value: std::ptr::null_mut(),
            traceback: std::ptr::null_mut(),
        };
        // SAFETY: GetExcInfo writes owned references (or null) to these
        // three independent locations. SetExcInfo steals the new reference
        // and, since CPython 3.11, derives type and traceback from the value.
        unsafe {
            ffi::PyErr_GetExcInfo(&mut saved.kind, &mut saved.value, &mut saved.traceback);
            ffi::PyErr_SetExcInfo(
                std::ptr::null_mut(),
                exception.clone().into_ptr(),
                std::ptr::null_mut(),
            );
        }
        saved
    }
}

impl Drop for Handled<'_> {
    fn drop(&mut self) {
        HANDLING.set(self.previous);
        // SAFETY: the Python token keeps this on the attached thread.
        // Transfer each owned reference from GetExcInfo exactly once.
        unsafe { ffi::PyErr_SetExcInfo(self.kind, self.value, self.traceback) };
    }
}

impl ExceptionHandler for PythonExceptions {
    fn is_iteration_end(&self, exception: &Value) -> bool {
        object(exception).is_some_and(|value| {
            Python::attach(|py| {
                value
                    .bind(py)
                    .is_instance_of::<pyo3::exceptions::PyStopIteration>()
            })
        })
    }

    fn begin_execution(&self) {
        // A nested VM invoked from Python must not consume an outer script's status.
        if !boundary::active() {
            crate::SCRIPT_EXIT.with(|slot| slot.take());
        }
    }

    fn enter(&self) -> Box<dyn ExceptionScope> {
        Box::new(boundary::Scope::push())
    }

    fn handling(&self, exception: &Value, run: Box<dyn FnOnce() + '_>) {
        let Some(value) = object(exception) else {
            return run();
        };
        Python::attach(|py| {
            let _handled = value
                .bind(py)
                .cast::<PyBaseException>()
                .ok()
                .map(Handled::install);
            run()
        });
    }

    fn matches(&self, exception: &Value, selector: &Value) -> Result<bool, String> {
        // Validate every entry even after a match. As in Python, an empty
        // tuple matches nothing and nested selector tuples are invalid.
        if let Value::Tuple(items) = selector {
            let Some((first, rest)) = items.split_first() else {
                return Ok(false);
            };
            let first = object(first).ok_or(SELECTOR)?;
            return Python::attach(|py| {
                let error = captured(py, exception);
                let mut found = matches_class(error.as_ref(), first.bind(py))?;
                for item in rest {
                    let class = object(item).ok_or(SELECTOR)?;
                    found |= matches_class(error.as_ref(), class.bind(py))?;
                }
                Ok(found)
            });
        }
        let selector = object(selector).ok_or(SELECTOR)?;
        Python::attach(|py| {
            let exception = captured(py, exception);
            let selector = selector.bind(py);
            if let Ok(items) = selector.cast::<PyTuple>() {
                let mut found = false;
                for item in items.iter() {
                    found |= matches_class(exception.as_ref(), &item)?;
                }
                Ok(found)
            } else {
                matches_class(exception.as_ref(), selector)
            }
        })
    }

    fn raise(&self, exception: &Value) -> Result<String, String> {
        let object = object(exception).ok_or(RAISE)?;
        Python::attach(|py| {
            let mut value = object.bind(py).clone();
            if exception_class(&value)? {
                // A class may require arguments or raise during construction.
                // Preserve the constructor's original Python failure as well.
                value = value.call0().map_err(format_error)?;
            }
            if value.cast::<PyBaseException>().is_err() {
                return Err(RAISE.into());
            }
            // Have CPython perform implicit exception chaining, including
            // cycle avoidance when a previous exception is raised again.
            // SAFETY: both arguments are live borrowed references to the
            // validated exception and its actual class. Immediately consume
            // the resulting error indicator on the same attached thread.
            unsafe { ffi::PyErr_SetObject(value.get_type().as_ptr(), value.as_ptr()) };
            Ok(format_error(PyErr::fetch(py)))
        })
    }

    fn restore(&self, exception: &Value, diagnostic: &str) {
        if object(exception).is_none() {
            return;
        }
        Python::attach(|py| {
            if let Some(error) = captured(py, exception) {
                record_script_exit(py, &error, diagnostic);
                boundary::remember(error, diagnostic);
            }
        });
    }
}
