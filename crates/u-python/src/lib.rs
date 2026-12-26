//! CPython backend. Only this crate knows the Python object model.
//! Protocol methods dispatch to Python itself, preserving reflected operations,
//! custom attributes, rich comparison results, lazy iteration and exceptions.
mod boundary;
mod callback;
mod conversion;
mod environment;
mod exceptions;
pub mod host;
#[cfg(test)]
mod index_tests;
mod nominal;
pub use environment::{configure, flush, info, linked_version, set_script};
pub use exceptions::PythonExceptions;

use conversion::{Keep, from_python, imported, opaque, to_python};
use pyo3::{
    basic::CompareOp,
    exceptions::PyTypeError,
    intern,
    prelude::*,
    types::{PyBool, PyDict, PyFloat, PyInt, PyIterator, PyModule, PyString, PyTuple},
};
use std::{any::Any, ffi::CStr, rc::Rc};
use u_runtime::{
    Value,
    foreign::{
        BinaryOp, CallArgs, CallbackContext, ContainerKind, ContextEntry, ForeignValue,
        SnapshotError, UnaryOp,
    },
};

pub fn import_module(name: &str) -> Result<Value, String> {
    let env = std::env::var_os("VIRTUAL_ENV")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|p| p.join(".venv"))
                .filter(|p| p.join("pyvenv.cfg").is_file())
        });
    configure(None, env.as_deref())?;
    import_configured(name)
}

/// Import using a previously selected embedded environment.
pub fn import_configured(name: &str) -> Result<Value, String> {
    Python::attach(|py| {
        if name == "python" {
            return imported(python_support_module(py)?.into_any());
        }
        if let Some(attribute) = name.strip_prefix("python.") {
            return python_support_module(py)?
                .getattr(attribute)
                .and_then(imported);
        }
        match py.import(name) {
            Ok(module) => imported(module.into_any()),
            Err(error) => {
                // A missing dependency *inside* a package must preserve the original
                // exception. Only a missing final component can mean a member.
                if let Some((parent, attribute)) = name.rsplit_once('.')
                    && error.is_instance_of::<pyo3::exceptions::PyModuleNotFoundError>(py)
                    && error
                        .value(py)
                        .getattr("name")
                        .and_then(|n| n.extract::<String>())
                        .is_ok_and(|n| n == name)
                {
                    return py.import(parent)?.getattr(attribute).and_then(imported);
                }
                Err(error)
            }
        }
    })
    .map_err(format_error)
}

struct PythonValue {
    object: Py<PyAny>,
    owner: Option<CallbackContext>,
}

// Both wrapper kinds expose the same conversion payload. Ordinary values
// have a zero-sized annotation cache and pay no allocation or branch cost.
struct PythonHandle<C> {
    value: PythonValue,
    annotations: C,
}

impl<C> std::ops::Deref for PythonHandle<C> {
    type Target = PythonValue;
    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

// Resolve the support module's own functions directly on each call. The
// Python frame stays visible and replacing a helper takes effect immediately.
// Subclasses and missing names may rely on dynamic attribute lookup.
#[inline]
fn call_bridge<'py>(
    module: &Bound<'py, PyModule>,
    name: &Bound<'py, PyString>,
    args: impl pyo3::call::PyCallArgs<'py>,
) -> PyResult<Bound<'py, PyAny>> {
    if module.is_exact_instance_of::<PyModule>()
        && let Some(helper) = module.dict().get_item(name)?
    {
        return helper.call1(args);
    }
    module.call_method1(name, args)
}

impl PythonValue {
    fn plain(self) -> Rc<dyn ForeignValue> {
        Rc::new(PythonHandle {
            value: self,
            annotations: (),
        })
    }

    fn invoke(&self, args: CallArgs, context: Option<&CallbackContext>) -> Result<Value, String> {
        Python::attach(|py| {
            let context = context.or(self.owner.as_ref());
            let mut conversion = conversion::ToPython::new(py, context);
            let bridge = python_support_module(py).map_err(format_error)?;
            let function = self.object.bind(py);
            // PyO3's fixed-arity tuple implementations use vectorcall. Avoid
            // staging a Vec, Python tuple and empty dict on the hottest paths.
            if args.named.is_empty() {
                let result = match args.positional.as_slice() {
                    [] => Some(call_bridge(&bridge, intern!(py, "_call0"), (function,))),
                    [a] => Some(call_bridge(
                        &bridge,
                        intern!(py, "_call1"),
                        (function, conversion.convert(a)?),
                    )),
                    [a, b] => Some(call_bridge(
                        &bridge,
                        intern!(py, "_call2"),
                        (function, conversion.convert(a)?, conversion.convert(b)?),
                    )),
                    [a, b, c] => Some(call_bridge(
                        &bridge,
                        intern!(py, "_call3"),
                        (
                            function,
                            conversion.convert(a)?,
                            conversion.convert(b)?,
                            conversion.convert(c)?,
                        ),
                    )),
                    _ => None,
                };
                if let Some(result) = result {
                    return result
                        .and_then(|v| from_python(v, context))
                        .map_err(format_error);
                }
            }
            let positional = conversion.tuple(&args.positional, 0)?;
            let keywords = PyDict::new(py);
            for (name, value) in &args.named {
                keywords
                    .set_item(name, conversion.convert(value)?)
                    .map_err(format_error)?;
            }
            call_bridge(
                &bridge,
                intern!(py, "invoke"),
                (function, positional, keywords),
            )
            .and_then(|v| from_python(v, context))
            .map_err(format_error)
        })
    }
    fn apply_binary(
        &self,
        op: BinaryOp,
        other: Value,
        reverse: bool,
        context: Option<&CallbackContext>,
    ) -> Result<Value, String> {
        use BinaryOp::*;
        Python::attach(|py| {
            let argument = to_python(py, &other, context)?;
            let (object, argument) = (self.object.bind(py), argument.bind(py));
            let (lhs, rhs) = if reverse {
                (argument, object)
            } else {
                (object, argument)
            };
            // Dispatch through CPython's numeric slots. rich_compare keeps
            // vector/mask results intact instead of asking for a scalar bool.
            match op {
                Add => lhs.add(rhs),
                Sub => lhs.sub(rhs),
                Mul => lhs.mul(rhs),
                MatMul => lhs.matmul(rhs),
                Pow => lhs.pow(rhs, py.None()),
                Div => lhs.div(rhs),
                FloorDiv => lhs.floor_div(rhs),
                BitAnd => lhs.bitand(rhs),
                BitOr => lhs.bitor(rhs),
                BitXor => lhs.bitxor(rhs),
                Shl => lhs.lshift(rhs),
                Shr => lhs.rshift(rhs),
                Rem => lhs.rem(rhs),
                Eq => lhs.rich_compare(rhs, CompareOp::Eq),
                Ne => lhs.rich_compare(rhs, CompareOp::Ne),
                Lt => lhs.rich_compare(rhs, CompareOp::Lt),
                Gt => lhs.rich_compare(rhs, CompareOp::Gt),
                Le => lhs.rich_compare(rhs, CompareOp::Le),
                Ge => lhs.rich_compare(rhs, CompareOp::Ge),
                And => lhs.bitand(rhs),
                Or => lhs.bitor(rhs),
            }
            .and_then(|v| from_python(v, context))
            .map_err(format_error)
        })
    }
    fn test_membership(
        &self,
        needle: Value,
        context: Option<&CallbackContext>,
    ) -> Result<bool, String> {
        Python::attach(|py| {
            let item = to_python(py, &needle, context)?;
            self.object
                .bind(py)
                .contains(item.bind(py))
                .map_err(format_error)
        })
    }
    fn assign_attr(
        &self,
        name: &str,
        value: Value,
        context: Option<&CallbackContext>,
    ) -> Result<(), String> {
        Python::attach(|py| {
            call_bridge(
                &python_support_module(py).map_err(format_error)?,
                intern!(py, "_set_attr"),
                (self.object.bind(py), name, to_python(py, &value, context)?),
            )
            .map(|_| ())
            .map_err(format_error)
        })
    }
    fn read_member(
        &self,
        name: &str,
        context: Option<&CallbackContext>,
        convert: fn(Bound<'_, PyAny>, Option<&CallbackContext>) -> PyResult<Value>,
    ) -> Result<Value, String> {
        Python::attach(|py| {
            python_support_module(py)
                .and_then(|bridge| {
                    call_bridge(
                        &bridge,
                        intern!(py, "_get_attr"),
                        (self.object.bind(py), name),
                    )
                })
                .and_then(|v| convert(v, context))
                .map_err(format_error)
        })
    }
    fn read_item(
        &self,
        index: Value,
        context: Option<&CallbackContext>,
        convert: fn(Bound<'_, PyAny>, Option<&CallbackContext>) -> PyResult<Value>,
    ) -> Result<Value, String> {
        let context = context.or(self.owner.as_ref());
        Python::attach(|py| {
            call_bridge(
                &python_support_module(py).map_err(format_error)?,
                intern!(py, "_get_item"),
                (self.object.bind(py), to_python(py, &index, context)?),
            )
            .and_then(|v| convert(v, context))
            .map_err(format_error)
        })
    }
    fn assign_item(
        &self,
        index: Value,
        value: Value,
        context: Option<&CallbackContext>,
    ) -> Result<(), String> {
        Python::attach(|py| {
            call_bridge(
                &python_support_module(py).map_err(format_error)?,
                intern!(py, "_set_item"),
                (
                    self.object.bind(py),
                    to_python(py, &index, context)?,
                    to_python(py, &value, context)?,
                ),
            )
            .map(|_| ())
            .map_err(format_error)
        })
    }
}
impl<C: nominal::Lookup> ForeignValue for PythonHandle<C> {
    fn as_any(&self) -> &dyn Any {
        &self.value
    }
    fn identical(&self, other: &dyn ForeignValue) -> bool {
        other
            .as_any()
            .downcast_ref::<PythonValue>()
            .is_some_and(|other| self.object.as_ptr() == other.object.as_ptr())
    }
    fn type_name(&self) -> Option<String> {
        Python::attach(|py| {
            let value = self.object.bind(py);
            // These exact scalar types can remain foreign even though they
            // share their names with U primitives. Explain why a native
            // annotation rejected them, without displaying the payload.
            if let Ok(integer) = value.cast_exact::<PyInt>()
                && integer.extract::<i64>().is_err()
            {
                return Some("Python int outside the signed 64-bit range".to_owned());
            }
            if let Ok(string) = value.cast_exact::<PyString>()
                && string.to_str().is_err()
            {
                return Some("Python str not representable as UTF-8".to_owned());
            }
            let class = value.get_type();
            class
                .fully_qualified_name()
                .or_else(|_| class.name())
                .ok()?
                .to_str()
                .ok()
                .map(str::to_owned)
        })
    }
    fn nominal_type(&self, path: &[&str]) -> Option<Rc<dyn u_runtime::foreign::ForeignType>> {
        Some(self.annotations.lookup(&self.value, path))
    }
    fn as_index(&self) -> Result<i64, String> {
        // On supported CPython versions PyO3 extracts i64 via PyLong_AsLong
        // or PyLong_AsLongLong. Both use PyNumber_Index for non-integers,
        // preserve __index__ failures and reject lossy __int__ conversions.
        Python::attach(|py| self.object.bind(py).extract::<i64>().map_err(format_error))
    }
    fn primitive(&self) -> Option<Value> {
        // Only an explicit U primitive contract asks to unbox a subclass.
        // Gate every extraction on the actual built-in layout. Calling
        // float(), int() or str() could run arbitrary conversion protocols.
        Python::attach(|py| {
            let value = self.object.bind(py);
            if let Ok(flag) = value.cast::<PyBool>() {
                return Some(Value::Bool(flag.is_true()));
            }
            if let Ok(number) = value.cast::<PyFloat>() {
                return Some(Value::Float(number.value()));
            }
            if let Ok(number) = value.cast::<PyInt>() {
                return number.extract::<i64>().ok().map(Value::Int);
            }
            let text = value.cast::<PyString>().ok()?;
            Some(Value::Str(text.to_str().ok()?.to_owned()))
        })
    }
    fn container_snapshot(
        &self,
        kind: ContainerKind,
        context: &CallbackContext,
    ) -> Result<Value, SnapshotError> {
        Python::attach(|py| conversion::container_snapshot(self.object.bind(py), kind, context))
    }
    fn is_callable(&self) -> bool {
        Python::attach(|py| self.object.bind(py).is_callable())
    }
    fn checked_callback(
        &self,
        context: &CallbackContext,
    ) -> Option<Rc<u_runtime::CheckedFunction>> {
        Python::attach(|py| callback::checked_callback(self.object.bind(py), context))
    }
    fn get_member(&self, name: &str) -> Result<Value, String> {
        self.read_member(name, self.owner.as_ref(), from_python)
    }
    fn member_receiver(&self, name: &str, context: &CallbackContext) -> Result<Value, String> {
        self.read_member(name, Some(context), conversion::keep_container)
    }
    fn set_member(&self, name: &str, value: Value) -> Result<(), String> {
        self.assign_attr(name, value, None)
    }
    fn set_member_with_context(
        &self,
        name: &str,
        value: Value,
        context: &CallbackContext,
    ) -> Result<(), String> {
        self.assign_attr(name, value, Some(context))
    }
    fn get_item(&self, index: Value) -> Result<Value, String> {
        self.read_item(index, None, from_python)
    }
    fn get_item_with_context(
        &self,
        index: Value,
        context: &CallbackContext,
    ) -> Result<Value, String> {
        self.read_item(index, Some(context), from_python)
    }
    fn item_receiver(&self, index: Value, context: &CallbackContext) -> Result<Value, String> {
        self.read_item(index, Some(context), conversion::keep_container)
    }
    fn set_item(&self, index: Value, value: Value) -> Result<(), String> {
        self.assign_item(index, value, None)
    }
    fn set_item_with_context(
        &self,
        index: Value,
        value: Value,
        context: &CallbackContext,
    ) -> Result<(), String> {
        self.assign_item(index, value, Some(context))
    }
    fn call(&self, args: CallArgs) -> Result<Value, String> {
        self.invoke(args, None)
    }
    fn call_with_context(
        &self,
        args: CallArgs,
        context: &CallbackContext,
    ) -> Result<Value, String> {
        self.invoke(args, Some(context))
    }
    fn unary(&self, op: UnaryOp) -> Result<Value, String> {
        Python::attach(|py| {
            let object = self.object.bind(py);
            match op {
                UnaryOp::Neg => object
                    .neg()
                    .and_then(|v| from_python(v, self.owner.as_ref()))
                    .map_err(format_error),
                UnaryOp::Invert => object
                    .bitnot()
                    .and_then(|v| from_python(v, self.owner.as_ref()))
                    .map_err(format_error),
                UnaryOp::Not => object
                    .is_truthy()
                    .map(|v| Value::Bool(!v))
                    .map_err(format_error),
                _ => Err("invalid Python unary operation".into()),
            }
        })
    }
    fn binary(&self, op: BinaryOp, other: Value, reverse: bool) -> Result<Value, String> {
        self.apply_binary(op, other, reverse, self.owner.as_ref())
    }
    fn binary_with_context(
        &self,
        op: BinaryOp,
        other: Value,
        reverse: bool,
        context: &CallbackContext,
    ) -> Result<Value, String> {
        self.apply_binary(op, other, reverse, Some(context))
    }
    fn contains(&self, needle: Value) -> Result<bool, String> {
        self.test_membership(needle, self.owner.as_ref())
    }
    fn contains_with_context(
        &self,
        needle: Value,
        context: &CallbackContext,
    ) -> Result<bool, String> {
        self.test_membership(needle, Some(context))
    }
    fn truthy(&self) -> Result<bool, String> {
        Python::attach(|py| self.object.bind(py).is_truthy().map_err(format_error))
    }
    fn explicit_int(&self, base: Option<i64>) -> Result<i64, String> {
        Python::attach(|py| {
            let value = self.object.bind(py);
            let int = py.get_type::<PyInt>();
            match base {
                Some(base) => int.call1((value, base)),
                None => int.call1((value,)),
            }
            .and_then(|number| number.extract::<i64>())
            .map_err(format_error)
        })
    }
    fn explicit_float(&self) -> Result<f64, String> {
        Python::attach(|py| {
            py.get_type::<PyFloat>()
                .call1((self.object.bind(py),))
                .and_then(|number| number.extract::<f64>())
                .map_err(format_error)
        })
    }
    fn explicit_str(&self) -> Result<String, String> {
        Python::attach(|py| {
            self.object
                .bind(py)
                .str()
                .and_then(|s| s.extract::<String>())
                .map_err(format_error)
        })
    }
    fn absolute(&self) -> Result<Value, String> {
        Python::attach(|py| {
            py.import("builtins")
                .and_then(|module| module.call_method1(intern!(py, "abs"), (self.object.bind(py),)))
                .and_then(|result| from_python(result, self.owner.as_ref()))
                .map_err(format_error)
        })
    }
    fn enter_context(&self) -> Result<Value, String> {
        Python::attach(|py| {
            let manager = self.object.bind(py);
            let entered = boundary::enter(manager).map_err(format_error)?;
            // Raw embedders have no callback owner for recovering U values.
            from_python(entered, None).map_err(|error| {
                let message = format_error(error);
                boundary::exit(manager, Some(&message))
                    .err()
                    .unwrap_or(message)
            })
        })
    }
    fn enter_context_for_block(
        &self,
        binding: Option<&CallbackContext>,
    ) -> Result<ContextEntry, String> {
        Python::attach(|py| {
            let entered = boundary::enter(self.object.bind(py)).map_err(format_error)?;
            let Some(context) = binding else {
                return Ok(ContextEntry::Entered(Value::Unit));
            };
            // The manager is already on the stack. Route conversion failures
            // through the same suppression and cleanup path as destructuring.
            Ok(match from_python(entered, Some(context)) {
                Ok(value) => ContextEntry::Entered(value),
                Err(error) => ContextEntry::BindingError(format_error(error)),
            })
        })
    }
    fn exit_context(&self, error: Option<&str>) -> Result<bool, String> {
        Python::attach(|py| boundary::exit(self.object.bind(py), error))
    }
    fn keyword_items(&self) -> Result<Vec<(String, Value)>, String> {
        Python::attach(|py| -> PyResult<_> {
            let mapping = self.object.bind(py);
            let keys = mapping
                .getattr_opt(intern!(py, "keys"))?
                .ok_or_else(|| PyTypeError::new_err("keyword expansion requires a mapping"))?;
            let mut items = Vec::new();
            for key in keys.call0()?.try_iter()? {
                let key = key?;
                let name = key
                    .extract::<String>()
                    .map_err(|_| PyTypeError::new_err("keyword names must be strings"))?;
                if items.len() >= conversion::MAX_NODES {
                    return Err(PyTypeError::new_err(
                        "keyword expansion exceeds one million entries",
                    ));
                }
                let value = mapping.get_item(&key)?;
                items.push((
                    name,
                    conversion::keep_container(value, self.owner.as_ref())?,
                ));
            }
            Ok(items)
        })
        .map_err(format_error)
    }
    fn export_names(&self) -> Result<Vec<String>, String> {
        Python::attach(|py| -> PyResult<Vec<String>> {
            let object = self.object.bind(py);
            match object.getattr("__all__") {
                Ok(exports) => exports.extract(),
                Err(error) if error.is_instance_of::<pyo3::exceptions::PyAttributeError>(py) => {
                    let namespace = object.getattr("__dict__")?;
                    let keys = namespace.call_method0("keys")?;
                    let mut exports = Vec::new();
                    for key in keys.try_iter()? {
                        if let Ok(name) = key?.extract::<String>()
                            && !name.starts_with('_')
                        {
                            exports.push(name);
                        }
                    }
                    Ok(exports)
                }
                Err(error) => Err(error),
            }
        })
        .map_err(format_error)
    }
    fn length(&self) -> Result<usize, String> {
        Python::attach(|py| self.object.bind(py).len().map_err(format_error))
    }
    fn iter(&self) -> Result<Rc<dyn ForeignValue>, String> {
        Python::attach(|py| {
            let object = self
                .object
                .bind(py)
                .try_iter()
                .map_err(format_error)?
                .unbind()
                .into_any();
            Ok(PythonValue {
                object,
                owner: self.owner.clone(),
            }
            .plain())
        })
    }
    fn is_iterator(&self) -> bool {
        Python::attach(|py| self.object.bind(py).cast::<PyIterator>().is_ok())
    }
    fn next(&self) -> Result<Option<Value>, String> {
        Python::attach(|py| {
            // Consume the actual iterator slot. Looking up __next__ on the
            // instance instead would allow a shadow attribute to hijack it.
            let iter = self
                .object
                .bind(py)
                .cast::<PyIterator>()
                .map_err(|_| "Python object is not an iterator".to_string())?;
            iter.clone()
                .next()
                .transpose()
                .and_then(|item| {
                    item.map(|v| from_python(v, self.owner.as_ref()))
                        .transpose()
                })
                .map_err(format_error)
        })
    }
    fn format(&self, spec: &str) -> Result<String, String> {
        Python::attach(|py| {
            py.import("builtins")
                .and_then(|builtins| {
                    builtins.call_method1(intern!(py, "format"), (self.object.bind(py), spec))
                })
                .and_then(|text| text.extract::<String>())
                .map_err(format_error)
        })
    }

    fn display(&self) -> String {
        Python::attach(|py| {
            self.object
                .bind(py)
                .repr()
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_else(|_| "<python object>".into())
        })
    }
}

// Embedders receive ordinary errors. Only a CLI can translate an uncaught
// SystemExit to an exit status, after flushing Python and dropping U state.
thread_local! {
    static SCRIPT_EXIT:std::cell::RefCell<Option<(String,u8)>>=const{std::cell::RefCell::new(None)};
}
pub fn take_script_exit(message: &str) -> Option<u8> {
    SCRIPT_EXIT.with(|slot| {
        slot.take()
            .filter(|(diagnostic, _)| diagnostic == message)
            .map(|(_, code)| code)
    })
}

/// Only an uncaught, outermost SystemExit should affect the CLI. Active
/// Python/U boundaries already own the original instance and its code.
fn record_script_exit(py: Python<'_>, error: &PyErr, diagnostic: &str) -> bool {
    let status = if error.is_instance_of::<pyo3::exceptions::PySystemExit>(py) {
        error.value(py).getattr("code").ok().and_then(|code| {
            if code.is_none() {
                Some(0)
            } else {
                code.cast::<PyInt>()
                    .ok()?
                    .extract::<i64>()
                    .ok()
                    .map(|n| n as u8)
            }
        })
    } else {
        None
    };
    if !boundary::active() {
        SCRIPT_EXIT.with(|slot| slot.replace(status.map(|code| (diagnostic.to_owned(), code))));
    }
    status.is_some()
}

fn format_error(error: PyErr) -> String {
    let diagnostic = Python::attach(|py| {
        let kind = error
            .get_type(py)
            .name()
            .map(|s| s.to_string())
            .unwrap_or_else(|_| "Exception".into());
        // Display sends a failing __str__ to sys.unraisablehook, running
        // arbitrary code while the original exception is in transit.
        let message = error
            .value(py)
            .str()
            .map(|text| text.to_string_lossy().into_owned())
            .unwrap_or_else(|_| format!("<unprintable {kind} object>"));
        let summary = format!("Python {kind}: {message}");
        // A callback already hands back the original PyErr. Formatting
        // every prior frame here makes repeated raises quadratic and calls
        // __str__ on causes and group members the caller may never display.
        if record_script_exit(py, &error, &summary) || boundary::returns_to_python() {
            return summary;
        }
        let Some(traceback) = error.traceback(py) else {
            return summary;
        };
        let handling = exceptions::handling();
        let trace = py
            .import("traceback")
            .and_then(|module| {
                if handling {
                    // Even format_exception(chain=False) may call __str__
                    // on the error already being handled. Render just this
                    // traceback and reuse the saved U diagnostic for context.
                    module.call_method1("format_tb", (traceback,))
                } else {
                    module.call_method1(
                        "format_exception",
                        (error.get_type(py), error.value(py), traceback),
                    )
                }
            })
            .and_then(|value| value.extract::<Vec<String>>())
            .map(|lines| lines.concat())
            .unwrap_or_default();
        if trace.is_empty() {
            summary
        } else if handling {
            format!("{summary}\nTraceback (most recent call last):\n{trace}")
        } else {
            format!("{summary}\n{trace}")
        }
    });
    boundary::remember(error, &diagnostic);
    diagnostic
}

#[pyfunction]
fn keep(value: Py<PyAny>) -> Keep {
    Keep(value)
}
#[pyfunction]
fn get_raw(value: &Bound<'_, PyAny>, name: &str) -> PyResult<Keep> {
    Ok(Keep(value.getattr(name)?.unbind()))
}
#[pyfunction]
fn item_raw(value: &Bound<'_, PyAny>, index: &Bound<'_, PyAny>) -> PyResult<Keep> {
    Ok(Keep(value.get_item(index)?.unbind()))
}
#[pyfunction(signature=(function, /, *args, **kwargs))]
fn call_raw(
    function: &Bound<'_, PyAny>,
    args: &Bound<'_, PyTuple>,
    kwargs: Option<&Bound<'_, PyDict>>,
) -> PyResult<Keep> {
    Ok(Keep(function.call(args, kwargs)?.unbind()))
}

fn python_support_module(py: Python<'_>) -> PyResult<Bound<'_, PyModule>> {
    static SUPPORT: pyo3::sync::PyOnceLock<Py<PyModule>> = pyo3::sync::PyOnceLock::new();
    let module = SUPPORT.get_or_try_init(py, || build_support_module(py).map(Bound::unbind))?;
    Ok(module.bind(py).clone())
}

fn build_support_module(py: Python<'_>) -> PyResult<Bound<'_, PyModule>> {
    let source = CStr::from_bytes_with_nul(
        concat!(include_str!("../../../stdlib/python/bridge.py"), "\0").as_bytes(),
    )
    .expect("Python support module contains embedded nul");
    let module = PyModule::from_code(py, source, c"bridge.py", c"_ulang_bridge")?;
    module.add_function(wrap_pyfunction!(keep, &module)?)?;
    module.add_function(wrap_pyfunction!(get_raw, &module)?)?;
    module.add_function(wrap_pyfunction!(call_raw, &module)?)?;
    module.add_function(wrap_pyfunction!(item_raw, &module)?)?;
    // Both names refer to one callable. Restrict the translation to U's
    // support module so ordinary Python imports retain their exact API.
    for &(owner, original, public) in u_syntax::contracts::CORE_ALIASES {
        if owner == "python" {
            module.add(public, module.getattr(original)?)?;
        }
    }
    Ok(module)
}
