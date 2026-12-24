//! Integration points for a Python process that owns a U interpreter.
//! The host keeps the interpreter alive and supplies its module diagnostics.
use pyo3::{
    exceptions::{PyBaseException, PyRuntimeError},
    intern,
    prelude::*,
    types::{PyDict, PyList, PyString},
};
use std::sync::OnceLock;
use u_runtime::{CallbackContext, RuntimeError, Value};

struct Host {
    collect: fn(),
    error: fn(String) -> PyErr,
}
static HOST: OnceLock<Host> = OnceLock::new();

/// Install the extension's owner-thread cleanup and error class. The normal
/// embedded CLI has neither a host registry nor a Python package.
pub fn install(collect: fn(), error: fn(String) -> PyErr) {
    HOST.get_or_init(|| Host { collect, error });
}

pub(crate) fn collect() {
    if let Some(host) = HOST.get() {
        (host.collect)();
    }
}

pub(crate) fn error(message: impl Into<String>) -> PyErr {
    let message = message.into();
    match HOST.get() {
        Some(host) => (host.error)(message),
        None => PyRuntimeError::new_err(message),
    }
}

/// Carry the U location out to Python without replacing the exception,
/// changing its message or running user attribute hooks. This is best effort.
/// The embedded CLI already shows its own source diagnostics.
pub(crate) fn note(error: &PyErr, file: &str, line: usize) {
    if HOST.get().is_none() || matches!(file, "" | "<foreign callback>" | "<foreign iterator>") {
        return;
    }
    const MAX_PATH: usize = 1024;
    let start = file.ceil_char_boundary(file.len().saturating_sub(MAX_PATH));
    let prefix = if start > 0 { "…" } else { "" };
    let note = format!("U source {prefix}{}:{line}", file[start..].escape_debug());
    let _ = Python::attach(|py| append_note(error.value(py), &note));
}

fn append_note(error: &Bound<'_, PyBaseException>, note: &str) -> PyResult<()> {
    let py = error.py();
    let base = py.get_type::<PyBaseException>();
    // CPython stores PEP 678 notes in the exception dictionary. Use its
    // built-in descriptor directly, even for a subclass overriding add_note,
    // __dict__, __getattribute__ or __setattr__.
    let attrs = base
        .getattr(intern!(py, "__dict__"))?
        .get_item(intern!(py, "__dict__"))?
        .call_method1(intern!(py, "__get__"), (error, &base))?
        .cast_into_exact::<PyDict>()?;
    let key = intern!(py, "__notes__");
    let text = PyString::new(py, note);
    // Allocate before checking keys. Creating a GC-tracked list can run
    // finalizers which mutate the dictionary. A non-string key might call
    // arbitrary __eq__ code on a hash collision with "__notes__".
    let fresh = PyList::empty(py);
    if attrs.len() > 128
        || attrs
            .iter()
            .any(|(k, _)| !k.is_exact_instance_of::<PyString>())
    {
        return Ok(());
    }
    let Some(existing) = attrs.get_item(key)? else {
        fresh.append(text)?;
        return attrs.set_item(key, fresh);
    };
    let Ok(notes) = existing.cast_exact::<PyList>() else {
        return Ok(());
    };
    if notes.len() >= 8 {
        return Ok(());
    }
    for item in notes.iter() {
        let Ok(item) = item.cast_exact::<PyString>() else {
            return Ok(());
        };
        if item.to_str()? == note {
            return Ok(());
        }
    }
    notes.append(text)
}

/// Revoke a Python module's handles as soon as the owner is closed, even
/// when the host closes it from inside one of its own callbacks.
pub fn invalidate(context: &CallbackContext) {
    super::callback::invalidate(context);
}

/// Convert using the same weak, interpreter-specific identity registry and
/// parameter checks as an ordinary U callback crossing into Python.
pub fn export(py: Python<'_>, value: &Value, context: &CallbackContext) -> PyResult<Py<PyAny>> {
    super::conversion::to_python(py, value, Some(context)).map_err(error)
}

/// Build a Python function with real parameter slots for code-inspecting tools.
pub fn as_function(callback: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
    super::python_support_module(callback.py())?
        .call_method1("as_function", (callback,))
        .map(Bound::unbind)
}

/// Select the visible inputs through the same adapter used by embedded U.
pub fn as_function_with_inputs(
    callback: &Bound<'_, PyAny>,
    inputs: Option<&Bound<'_, PyAny>>,
    bind: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    if inputs.is_none() && bind.is_none() {
        return as_function(callback);
    }
    let py = callback.py();
    let options = PyDict::new(py);
    options.set_item("inputs", inputs)?;
    options.set_item("bind", bind)?;
    super::python_support_module(py)?
        .call_method("as_function", (callback,), Some(&options))
        .map(Bound::unbind)
}

/// Preserve an exception raised by Python during module initialization.
/// Only failures originating in U need the host's diagnostic renderer.
pub fn run<T>(
    run: impl FnOnce() -> Result<T, RuntimeError>,
    render: impl FnOnce(RuntimeError) -> PyErr,
) -> PyResult<T> {
    super::boundary::protect(
        run,
        |error| {
            let line = error
                .src
                .inner()
                .bytes()
                .take(error.span.offset())
                .filter(|&c| c == b'\n')
                .count()
                + 1;
            (&error.message, Some((error.src.name(), line)))
        },
        render,
    )
}
