//! A Python handle can be released from any thread. Keep Rc-based values on
//! their owner and release all remaining entries when the interpreter drops.
//! A registry borrow must never span a call into Python or U.
mod protocol;
use crate::{
    conversion::{from_python, to_python},
    format_error,
};
use protocol::{SPECIAL_METHODS, native_object, wrap_instance};
use pyo3::{
    PyTraverseError,
    exceptions::{PyAttributeError, PyKeyError, PyStopIteration, PyTypeError, PyValueError},
    gc::PyVisit,
    prelude::*,
    types::{PyDict, PyInt, PyTuple, PyWeakrefReference},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, ThreadId},
};
use u_runtime::{
    Value,
    foreign::{CallArgs, CallbackContext, ParameterKind},
};

struct Entry {
    handle: Weak<()>,
    value: Value,
    context: CallbackContext,
    python: Option<Py<PyWeakrefReference>>,
}

// Only pointer identity is observed. Entries own the corresponding Rc values
// for at least as long as their keys remain in the registry.
#[derive(Clone, Copy, Hash, Eq, PartialEq)]
enum Identity {
    Object(*const ()),
    Method(*const (), *const ()),
    Variant(*const (), usize),
    VariantMethod(*const (), usize, *const ()),
}

impl Identity {
    fn of(value: &Value) -> Option<Self> {
        match value {
            Value::BoundEnumMethod(receiver, method) => match receiver.as_ref() {
                Value::Enum(owner) => Some(Self::Method(
                    Rc::as_ptr(owner).cast(),
                    Rc::as_ptr(method).cast(),
                )),
                Value::Tag(_, _, _, Some(owner)) => Some(Self::VariantMethod(
                    Rc::as_ptr(owner).cast(),
                    receiver.host_variant_index()?,
                    Rc::as_ptr(method).cast(),
                )),
                _ => None,
            },
            Value::Instance(v) => Some(Self::Object(Rc::as_ptr(v).cast())),
            Value::Function(v) => Some(Self::Object(Rc::as_ptr(v).cast())),
            Value::CheckedFunction(v) => Some(Self::Object(Rc::as_ptr(v).cast())),
            Value::Class(v) => Some(Self::Object(Rc::as_ptr(v).cast())),
            Value::Enum(v) => Some(Self::Object(Rc::as_ptr(v).cast())),
            Value::Interface(v) => Some(Self::Object(Rc::as_ptr(v).cast())),
            Value::TagConstructor(_, _, _, owner) | Value::Tag(_, _, _, Some(owner)) => Some(
                Self::Variant(Rc::as_ptr(owner).cast(), value.host_variant_index()?),
            ),
            Value::Iterator(v) => Some(Self::Object(Rc::as_ptr(v).cast())),
            Value::BoundMethod(owner, method, _) => Some(Self::Method(
                Rc::as_ptr(owner).cast(),
                Rc::as_ptr(method).cast(),
            )),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Registry {
    entries: HashMap<u64, Entry>,
    live: HashMap<Identity, Vec<u64>>,
    closing: Vec<CallbackContext>,
}

impl Registry {
    fn closed(&self, context: &CallbackContext) -> bool {
        self.closing
            .iter()
            .any(|other| other.is_same_interpreter(context))
    }
    fn remove(&mut self, id: u64) -> Option<Entry> {
        let entry = self.entries.remove(&id)?;
        if let Some(identity) = Identity::of(&entry.value)
            && let Some(ids) = self.live.get_mut(&identity)
        {
            ids.retain(|other| *other != id);
            if ids.is_empty() {
                self.live.remove(&identity);
            }
        }
        Some(entry)
    }

    fn reference(
        &self,
        py: Python<'_>,
        identity: Identity,
        context: &CallbackContext,
    ) -> Option<Py<PyWeakrefReference>> {
        self.live.get(&identity)?.iter().rev().find_map(|id| {
            let entry = self.entries.get(id)?;
            if !entry.context.is_same_interpreter(context) || entry.handle.strong_count() == 0 {
                return None;
            }
            Some(entry.python.as_ref()?.clone_ref(py))
        })
    }
}
thread_local! {
    static NEEDS_SWEEP:Arc<AtomicBool>=Arc::default();
    static HANDLES: RefCell<Registry>=RefCell::default();
}
static NEXT: AtomicU64 = AtomicU64::new(1);

// Only IDs are sent through Python. Rc, RefCell and interpreter internals
// never cross the owner thread, even when garbage collection runs elsewhere.
struct Handle {
    owner: ThreadId,
    id: u64,
    _token: Arc<()>,
    needs_sweep: Arc<AtomicBool>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.owner != thread::current().id() {
            self.needs_sweep.store(true, Ordering::Release);
        } else {
            let _ = HANDLES.try_with(|table| match table.try_borrow_mut() {
                Ok(mut registry) => registry.remove(self.id),
                Err(_) => {
                    self.needs_sweep.store(true, Ordering::Release);
                    None
                }
            });
        }
    }
}
fn sweep_released(flag: &AtomicBool) {
    if flag.load(Ordering::Acquire) && flag.swap(false, Ordering::AcqRel) {
        release_expired();
    }
}

/// A reentrant close may happen while an invocation still owns a temporary
/// strong reference to the VM. Revoke old handles and block registrations
/// until that invocation unwinds. CallbackContext itself is weak.
pub(crate) fn invalidate(context: &CallbackContext) {
    context.on_drop(release_expired);
    let _ = HANDLES.try_with(|table| table.borrow_mut().closing.push(context.clone()));
    release_expired();
}

fn release_expired() {
    let _ = HANDLES.try_with(|table| {
        let mut table = table.try_borrow_mut().ok()?;
        table.closing.retain(CallbackContext::is_alive);
        let expired = table
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.handle.strong_count() == 0
                    || !entry.context.is_alive()
                    || table.closed(&entry.context)
            })
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        Some(
            expired
                .into_iter()
                .filter_map(|id| table.remove(id))
                .collect::<Vec<_>>(),
        )
    });
}

impl Handle {
    fn register(value: &Value, context: &CallbackContext) -> Result<Self, String> {
        if !context.is_alive() || HANDLES.with_borrow(|table| table.closed(context)) {
            return Err("U interpreter has expired".into());
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let token = Arc::new(());
        let needs_sweep = NEEDS_SWEEP.with(Arc::clone);
        sweep_released(&needs_sweep);
        context.on_drop(release_expired);
        HANDLES.with(|table| {
            table.borrow_mut().entries.insert(
                id,
                Entry {
                    handle: Arc::downgrade(&token),
                    value: value.clone(),
                    context: context.clone(),
                    python: None,
                },
            );
        });
        Ok(Self {
            owner: thread::current().id(),
            id,
            _token: token,
            needs_sweep,
        })
    }
    fn resolve(&self) -> PyResult<(Value, CallbackContext)> {
        crate::host::collect();
        if thread::current().id() != self.owner {
            return Err(crate::host::error(
                "Python must use a U object or callback on its owning interpreter thread",
            ));
        }
        // An application may reuse a fixed set of callbacks forever. Drain
        // foreign-thread releases even if it never registers another one.
        sweep_released(&self.needs_sweep);
        HANDLES
            .with(|table| {
                table
                    .borrow()
                    .entries
                    .get(&self.id)
                    .map(|entry| (entry.value.clone(), entry.context.clone()))
            })
            .ok_or_else(|| {
                crate::host::error("U object or callback expired because its interpreter closed")
            })
    }
}

#[pyclass(module = "ulang", frozen, weakref)]
struct UCallback {
    handle: Handle,
    // Python-owned metadata belongs to this live wrapper, never the interpreter.
    // Once initialized, the edge to the dict is immutable. The dict is tracked
    // by Python's cyclic GC and can itself break a callback -> dict -> callback cycle.
    attributes: OnceLock<Py<PyDict>>,
}

impl UCallback {
    fn attributes<'py>(&self, py: Python<'py>) -> &Bound<'py, PyDict> {
        if let Some(dict) = self.attributes.get() {
            return dict.bind(py);
        }
        // Allocation may run Python finalizers. Never hold the lock across it.
        let empty = PyDict::new(py).unbind();
        self.attributes.get_or_init(|| empty).bind(py)
    }

    fn reserved(name: &str) -> bool {
        name.starts_with("__") && name.ends_with("__")
    }
}

#[pyclass(module = "ulang", frozen, subclass, weakref)]
struct UType(Handle);

#[pyclass(module="ulang", frozen, extends=UType)]
struct UClass;

#[pyclass(module = "ulang", frozen, subclass, weakref)]
struct UObject(Handle);

// A Python-defined subclass needs a constructor. A private, single-use
// ticket transfers the handle without exposing a registry ID to Python.
#[pyclass(module = "ulang")]
struct ObjectTicket(Option<Handle>);

impl ObjectTicket {
    fn take(&mut self) -> PyResult<UObject> {
        self.0
            .take()
            .map(UObject)
            .ok_or_else(|| PyTypeError::new_err("invalid U object ticket"))
    }
}

#[pyclass(module="ulang", frozen, extends=UObject)]
struct UCallableObject;

#[pyclass(module="ulang", frozen, subclass, extends=UObject)]
struct UIterator;

#[pymethods]
impl UIterator {
    #[new]
    fn new(ticket: &mut ObjectTicket) -> PyResult<(Self, UObject)> {
        Ok((Self, ticket.take()?))
    }
    fn __iter__(slf: PyRef<'_, Self>) -> PyResult<PyRef<'_, Self>> {
        slf.as_super().0.resolve()?;
        Ok(slf)
    }
    fn __next__(slf: PyRef<'_, Self>, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let (iterator, ctx) = slf.as_super().0.resolve()?;
        crate::boundary::callback(|| ctx.advance(&iterator))
            .map_err(|cause| {
                // Only Ok(None) denotes normal exhaustion. Do not let
                // Python silently truncate the stream when e.g. an inner
                // callback calls next() on an unrelated empty iterator.
                if cause.is_instance_of::<PyStopIteration>(py) {
                    let error = crate::host::error("U iterator raised StopIteration");
                    error.set_cause(py, Some(cause));
                    error
                } else {
                    cause
                }
            })?
            .map(|item| to_python(py, &item, Some(&ctx)))
            .transpose()
            .map_err(crate::host::error)
    }
}

/// The dynamic conversion path deliberately retains Python callbacks.
/// An explicit function contract can reuse its own checked value without
/// introducing another U → Python → U call on every round trip. Inspect the
/// registry directly, without running finalizers or resolving attributes.
pub(crate) fn checked_callback(
    object: &Bound<'_, PyAny>,
    context: &CallbackContext,
) -> Option<Rc<u_runtime::CheckedFunction>> {
    let handle = &object.cast_exact::<UCallback>().ok()?.get().handle;
    if thread::current().id() != handle.owner || !context.is_alive() {
        return None;
    }
    HANDLES.with(|table| {
        let table = table.try_borrow().ok()?;
        let entry = table.entries.get(&handle.id)?;
        if !context.is_same_interpreter(&entry.context) || table.closed(context) {
            return None;
        }
        match &entry.value {
            Value::CheckedFunction(function) => Some(function.clone()),
            _ => None,
        }
    })
}

/// Only the originating interpreter may recover native U bindings. Keep
/// function wrappers callable as Python handles, as required by python.keep.
pub(crate) fn unwrap_object(
    object: &Bound<'_, PyAny>,
    context: &CallbackContext,
) -> PyResult<Option<Value>> {
    // UCallback is final. UObject and UType both have bridge-defined subclasses.
    let instance = native_object(object)?;
    let (handle, recover) = if let Some(instance) = &instance {
        (&instance.get().0, true)
    } else if let Ok(declaration) = object.cast::<UType>() {
        (&declaration.get().0, true)
    } else if let Ok(function) = object.cast_exact::<UCallback>() {
        (&function.get().handle, false)
    } else {
        return Ok(None);
    };
    let (value, owner) = handle.resolve()?;
    if !context.is_same_interpreter(&owner) {
        return Err(PyTypeError::new_err(
            "cannot pass an object or callback from a different U interpreter",
        ));
    }
    Ok(recover.then_some(value))
}

pub(crate) fn wrap(
    py: Python<'_>,
    value: &Value,
    context: &CallbackContext,
) -> Result<Py<PyAny>, String> {
    crate::host::collect();
    let identity = Identity::of(value);
    let find = |key| {
        let reference = HANDLES.with_borrow(|table| table.reference(py, key, context))?;
        reference.bind(py).upgrade().map(Bound::unbind)
    };
    if let Some(existing) = identity.and_then(find) {
        return Ok(existing);
    }
    let handle = Handle::register(value, context)?;
    let id = handle.id;
    let mut watch = false;
    let object = if matches!(value, Value::Class(_)) {
        Py::new(py, (UClass, UType(handle)))
            .map(|v| v.into_any())
            .map_err(format_error)
    } else if matches!(value, Value::Enum(_) | Value::Interface(_)) {
        Py::new(py, UType(handle))
            .map(|v| v.into_any())
            .map_err(format_error)
    } else if matches!(value, Value::Iterator(_)) {
        Py::new(py, (UIterator, UObject(handle)))
            .map(Py::into_any)
            .map_err(format_error)
    } else if matches!(value, Value::Instance(_) | Value::Tag(..)) {
        let (object, pending) = wrap_instance(py, value, handle).map_err(format_error)?;
        watch = pending;
        Ok(object)
    } else if value.is_callable() {
        Py::new(
            py,
            UCallback {
                handle,
                attributes: OnceLock::new(),
            },
        )
        .map(|v| v.into_any())
        .map_err(format_error)
    } else {
        Py::new(py, UObject(handle))
            .map(|v| v.into_any())
            .map_err(format_error)
    }?;
    // Python owns the lifetime. A callback retained by a foreign library is
    // reused for unregister() and identity comparisons, without pinning it.
    if let Some(key) = identity {
        let weak = PyWeakrefReference::new(object.bind(py))
            .map_err(format_error)?
            .unbind();
        // Allocation or protocol selection can run a trace hook or finalizer.
        // Prefer any live wrapper published by that nested call.
        if let Some(existing) = find(key) {
            return Ok(existing);
        }
        HANDLES.with_borrow_mut(|table| {
            if let Some(entry) = table.entries.get_mut(&id) {
                entry.python = Some(weak);
                table.live.entry(key).or_default().push(id);
            }
        });
        if watch {
            // A nested call may have specialized the key before publication.
            protocol::refresh_subscript(value)?;
        }
    }
    Ok(object)
}

#[pymethods]
impl UType {
    fn __repr__(&self) -> PyResult<String> {
        Ok(self.0.resolve()?.0.to_string())
    }

    fn __dir__(slf: &Bound<'_, Self>) -> PyResult<Vec<String>> {
        slf.get().0.directory(slf.as_any())
    }

    fn __getattr__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.0.attribute(py, name)
    }

    fn __instancecheck__(&self, object: &Bound<'_, PyAny>) -> PyResult<bool> {
        let (declaration, context) = self.0.resolve()?;
        let Some(object) = native_object(object)? else {
            return Ok(false);
        };
        let (value, owner) = object.get().0.resolve()?;
        Ok(owner.is_same_interpreter(&context) && declaration.host_instance_check(&value))
    }
}

#[pymethods]
impl UClass {
    #[pyo3(signature=(*args, **kwargs))]
    fn __call__(
        slf: PyRef<'_, Self>,
        py: Python<'_>,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        slf.as_super().0.invoke(py, args, kwargs)
    }
}

#[pymethods]
impl UCallback {
    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        if let Some(dict) = self.attributes.get() {
            visit.call(dict)?;
        }
        Ok(())
    }

    // Like Python functions, a copied hook keeps its original lexical bindings.
    fn __copy__(slf: PyRef<'_, Self>) -> PyResult<PyRef<'_, Self>> {
        slf.handle.resolve()?;
        Ok(slf)
    }
    fn __deepcopy__<'py>(
        slf: PyRef<'py, Self>,
        _memo: &Bound<'_, PyAny>,
    ) -> PyResult<PyRef<'py, Self>> {
        Self::__copy__(slf)
    }

    #[getter(__dict__)]
    fn dict(&self, py: Python<'_>) -> PyResult<Py<PyDict>> {
        self.handle.resolve()?;
        Ok(self.attributes(py).clone().unbind())
    }

    fn __dir__(slf: &Bound<'_, Self>) -> PyResult<Vec<String>> {
        let mut names = slf.get().handle.directory(slf.as_any())?;
        if let Some(dict) = slf.get().attributes.get() {
            for key in dict.bind(slf.py()).keys() {
                if let Ok(name) = key.extract::<String>()
                    && !Self::reserved(&name)
                {
                    names.push(name);
                }
            }
            names.sort_unstable();
            names.dedup();
        }
        Ok(names)
    }
    fn __repr__(&self) -> PyResult<String> {
        let (value, _) = self.handle.resolve()?;
        if let Some(name) = value.host_qualified_name() {
            let kind = if matches!(value, Value::TagConstructor(..)) {
                "variant"
            } else {
                "method"
            };
            Ok(format!("<U {kind} {name}>"))
        } else if let Some(info) = value.host_callable_signature() {
            Ok(format!("<U function {}>", info.name))
        } else {
            Ok(value.to_string())
        }
    }
    fn __getattr__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        if !Self::reserved(name)
            && let Some(dict) = self.attributes.get()
        {
            self.handle.resolve()?;
            if let Some(value) = dict.bind(py).get_item(name)? {
                return Ok(value.unbind());
            }
        }
        self.handle.attribute(py, name)
    }
    fn __setattr__(&self, name: &str, value: Bound<'_, PyAny>) -> PyResult<()> {
        self.handle.resolve()?;
        if Self::reserved(name) {
            return Err(PyAttributeError::new_err(format!(
                "read-only callback attribute {name}"
            )));
        }
        self.attributes(value.py()).set_item(name, value)
    }
    fn __delattr__(&self, py: Python<'_>, name: &str) -> PyResult<()> {
        self.handle.resolve()?;
        if !Self::reserved(name)
            && let Some(dict) = self.attributes.get()
        {
            match dict.bind(py).del_item(name) {
                Err(error) if error.is_instance_of::<PyKeyError>(py) => {}
                result => return result,
            }
        }
        Err(PyAttributeError::new_err(name.to_owned()))
    }
    #[pyo3(signature=(*args, **kwargs))]
    fn __call__(
        &self,
        py: Python<'_>,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        self.handle.invoke(py, args, kwargs)
    }
}

#[pymethods]
impl UCallableObject {
    #[pyo3(signature=(*args, **kwargs))]
    fn __call__(
        slf: PyRef<'_, Self>,
        py: Python<'_>,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        slf.as_super().0.invoke(py, args, kwargs)
    }
}

impl Handle {
    fn invoke(
        &self,
        py: Python<'_>,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let (callable, context) = self.resolve()?;
        let key = callable.host_delete_key();
        let mut input = CallArgs::positional(
            args.iter()
                .enumerate()
                .map(|(i, v)| {
                    if key.is_some_and(|(_, repeated)| i == 0 || repeated) {
                        self.index_value(v)
                    } else {
                        from_python(v, Some(&context))
                    }
                })
                .collect::<PyResult<Vec<_>>>()?,
        );
        if let Some(kwargs) = kwargs {
            for (k, v) in kwargs.iter() {
                let name: String = k.extract()?;
                let value = if key.and_then(|(label, _)| label) == Some(name.as_str()) {
                    self.index_value(v)?
                } else {
                    from_python(v, Some(&context))?
                };
                input.named.insert(name, value);
            }
        }
        let result = crate::boundary::callback(|| context.call_value(callable, input))?;
        to_python(py, &result, Some(&context)).map_err(crate::host::error)
    }
    fn directory(&self, object: &Bound<'_, PyAny>) -> PyResult<Vec<String>> {
        let (value, _) = self.resolve()?;
        let mut names = object.get_type().dir()?.extract::<Vec<String>>()?;
        names.retain(|name| !name.starts_with("_ulang_"));
        names.extend(value.host_member_names());
        if value.host_callable_signature().is_some() {
            names.extend(
                [
                    "__signature__",
                    "__annotations__",
                    "__name__",
                    "__qualname__",
                ]
                .map(String::from),
            );
        } else if matches!(value, Value::Enum(_) | Value::Interface(_)) {
            names.extend(["__name__", "__qualname__"].map(String::from));
        }
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    fn attribute(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        let (value, ctx) = self.resolve()?;
        if matches!(
            name,
            "__signature__" | "__annotations__" | "__name__" | "__qualname__"
        ) {
            if name == "__qualname__"
                && let Some(name) = value.host_qualified_name()
            {
                return Ok(name.into_pyobject(py)?.unbind().into_any());
            }
            if matches!(name, "__name__" | "__qualname__")
                && matches!(value, Value::Enum(_) | Value::Interface(_))
                && let Some(name) = value.host_type_name()
            {
                return Ok(name.into_pyobject(py)?.unbind().into_any());
            }
            if let Some(info) = value.host_callable_signature() {
                if matches!(name, "__name__" | "__qualname__") {
                    return Ok(info.name.into_pyobject(py)?.unbind().into_any());
                }
                // Use inspect.Parameter's public kind names, independent of
                // the numeric discriminants of either language's enums.
                let params = info
                    .params
                    .into_iter()
                    .zip(info.specs)
                    .map(|((name, ty, optional), spec)| {
                        let kind = match spec.kind {
                            ParameterKind::PositionalOnly => "POSITIONAL_ONLY",
                            ParameterKind::PositionalOrNamed => "POSITIONAL_OR_KEYWORD",
                            ParameterKind::KeywordOnly => "KEYWORD_ONLY",
                            ParameterKind::VarPositional => "VAR_POSITIONAL",
                            ParameterKind::VarKeyword => "VAR_KEYWORD",
                        };
                        (name, ty, optional, kind)
                    })
                    .collect::<Vec<_>>();
                let support = crate::python_support_module(py)?;
                let signature = support.call_method1("_signature", (params, info.return_type))?;
                return if name == "__annotations__" {
                    Ok(support.call_method1("_annotations", (signature,))?.unbind())
                } else {
                    Ok(signature.unbind())
                };
            }
        }
        let member = ctx
            .get_member(value, name)
            .map_err(PyAttributeError::new_err)?;
        to_python(py, &member, Some(&ctx)).map_err(crate::host::error)
    }

    fn index_value(&self, item: Bound<'_, PyAny>) -> PyResult<Value> {
        // Only the lossless __index__ protocol is allowed. A host hook
        // can reenter U or close the owning interpreter.
        let index = item.extract::<i64>()?;
        if !item.is_instance_of::<PyInt>() {
            self.resolve()?;
        }
        Ok(Value::Int(index))
    }

    fn call_method(
        &self,
        name: &str,
        values: Vec<Bound<'_, PyAny>>,
    ) -> PyResult<(Value, CallbackContext)> {
        let (value, ctx) = self.resolve()?;
        let method = ctx.get_member(value, name).map_err(PyTypeError::new_err)?;
        let integer_key =
            matches!(name, "__getitem__" | "__setitem__") && method.host_bound_key_is_int();
        let values = values
            .into_iter()
            .enumerate()
            .map(|(position, item)| {
                if position == 0 && integer_key {
                    self.index_value(item)
                } else {
                    from_python(item, Some(&ctx))
                }
            })
            .collect::<PyResult<Vec<_>>>()?;
        let result =
            crate::boundary::callback(|| ctx.call_value(method, CallArgs::positional(values)))?;
        Ok((result, ctx))
    }
}

#[pymethods]
impl UObject {
    #[new]
    fn new(ticket: &mut ObjectTicket) -> PyResult<Self> {
        ticket.take()
    }
    fn __dir__(slf: &Bound<'_, Self>) -> PyResult<Vec<String>> {
        slf.get().0.directory(slf.as_any())
    }
    fn __repr__(&self) -> PyResult<String> {
        Ok(self.0.resolve()?.0.to_string())
    }
    fn __getattr__(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        self.0.attribute(py, name)
    }
    fn __setattr__(&self, name: &str, value: Bound<'_, PyAny>) -> PyResult<()> {
        let (object, ctx) = self.0.resolve()?;
        let replacement = from_python(value, Some(&ctx))?;
        crate::boundary::protect(
            || ctx.set_member(object, name, replacement),
            |message| (message.as_str(), None),
            PyAttributeError::new_err,
        )
    }
    #[pyo3(signature=(*args, **kwargs))]
    fn _ulang_call(
        &self,
        py: Python<'_>,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        self.0.invoke(py, args, kwargs)
    }
    fn _ulang_len(&self) -> PyResult<usize> {
        let (value, _) = self.0.call_method("__len__", Vec::new())?;
        match value {
            Value::Int(n) => usize::try_from(n)
                .map_err(|_| PyValueError::new_err("__len__ must return a nonnegative size")),
            _ => Err(PyTypeError::new_err("__len__ must return int")),
        }
    }
    fn _ulang_check_sequence(&self) -> PyResult<()> {
        if self.0.resolve()?.0.host_accepts_integer_subscript() {
            Ok(())
        } else {
            Err(PyTypeError::new_err(
                "U mapping no longer accepts integer positions",
            ))
        }
    }
    fn __bool__(&self) -> PyResult<bool> {
        let (value, ctx) = self.0.resolve()?;
        if value.host_has_method("__bool__") {
            let method = ctx
                .get_member(value.clone(), "__bool__")
                .map_err(crate::host::error)?;
            return match crate::boundary::callback(|| ctx.call_value(method, CallArgs::default()))?
            {
                Value::Bool(b) => Ok(b),
                _ => Err(PyTypeError::new_err("__bool__ must return bool")),
            };
        }
        if !value.host_has_method("__len__") {
            return Ok(true);
        }
        Ok(self._ulang_len()? != 0)
    }
    fn _ulang_iter(slf: PyRef<'_, Self>) -> PyResult<Py<PyAny>> {
        let py = slf.py();
        let (value, ctx) = slf.0.resolve()?;
        let name = if value.implements_interface("Iterable") {
            "iter"
        } else {
            "__iter__"
        };
        if value.host_has_method(name) {
            let method = ctx.get_member(value, name).map_err(crate::host::error)?;
            let result = crate::boundary::callback(|| ctx.call_value(method, CallArgs::default()))?;
            if matches!(result, Value::Instance(_)) && !result.implements_interface("Iterator") {
                return Err(PyTypeError::new_err(
                    "expected a U iterator from the iteration method",
                ));
            }
            let object = to_python(py, &result, Some(&ctx)).map_err(crate::host::error)?;
            return Ok(object.bind(py).try_iter()?.unbind().into_any());
        }
        // A sequence may expose just a length and integer subscripting.
        // Never reinterpret arbitrary __getitem__ keys as bounded indexes.
        let n = slf._ulang_len()?;
        Ok(crate::python_support_module(py)?
            .call_method1("_sequence_iter", (slf, n))?
            .unbind())
    }
    fn _ulang_getitem(&self, py: Python<'_>, key: Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let (result, ctx) = self.0.call_method("__getitem__", vec![key])?;
        to_python(py, &result, Some(&ctx)).map_err(crate::host::error)
    }
    fn _ulang_special(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        if !SPECIAL_METHODS.contains(name) {
            return Err(PyAttributeError::new_err(name.to_owned()));
        }
        self.0.attribute(py, name)
    }
    fn _ulang_setitem(&self, key: Bound<'_, PyAny>, replacement: Bound<'_, PyAny>) -> PyResult<()> {
        self.0.call_method("__setitem__", vec![key, replacement])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
    use u_runtime::{Interpreter, NativeIterator};

    #[test]
    fn closing_rejects_existing_and_new_handles_until_the_vm_finishes() {
        let interpreter = Interpreter::default();
        let other = Interpreter::default();
        let context = interpreter.callback_context();
        let iterator = Rc::new(RefCell::new(NativeIterator::Range(0..3)));
        let weak = Rc::downgrade(&iterator);
        let active = Handle::register(&Value::Iterator(iterator), &context).unwrap();
        let independent = Handle::register(&Value::Int(7), &other.callback_context()).unwrap();
        invalidate(&context);
        assert!(weak.upgrade().is_none());
        assert!(active.resolve().is_err());
        assert!(Handle::register(&Value::Int(1), &context).is_err());
        assert!(matches!(independent.resolve().unwrap().0, Value::Int(7)));
        drop(interpreter);
        HANDLES.with_borrow(|table| assert!(table.closing.is_empty()));
    }

    #[test]
    fn invoking_a_retained_handle_releases_entries_dropped_on_workers() {
        let interpreter = Interpreter::default();
        let context = interpreter.callback_context();
        let iterator = Rc::new(RefCell::new(NativeIterator::Range(0..3)));
        let weak = Rc::downgrade(&iterator);
        let pending = Handle::register(&Value::Iterator(iterator), &context).unwrap();
        let active = Handle::register(&Value::Int(7), &context).unwrap();
        thread::spawn(move || drop(pending)).join().unwrap();
        assert!(weak.upgrade().is_some());
        assert!(matches!(active.resolve().unwrap().0, Value::Int(7)));
        assert!(weak.upgrade().is_none());
    }
}
