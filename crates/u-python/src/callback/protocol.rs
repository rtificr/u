//! Select Python protocols for exported U instances and recover live
//! objects on reentry. The native handle owns the registry ticket. The
//! optional Python view provides per-declaration operator dispatch.
use super::*;
use pyo3::types::PyType;
use std::{collections::HashSet, sync::LazyLock};

// Specialization can happen inside U without returning the object to Python.
// Collect weak references first. A Python audit hook may call back into U or
// close the owner while a generated sequence becomes a mapping.
pub(super) fn refresh_subscript(value: &Value) -> Result<(), String> {
    if value.host_accepts_integer_subscript() {
        return Ok(());
    }
    let Some(identity) = Identity::of(value) else {
        return Ok(());
    };
    Python::attach(|py| {
        let references = HANDLES.with_borrow(|registry| {
            registry
                .live
                .get(&identity)
                .into_iter()
                .flatten()
                .filter_map(|id| {
                    let weak = registry.entries.get(id)?.python.as_ref()?;
                    Some(weak.clone_ref(py))
                })
                .collect::<Vec<_>>()
        });
        for reference in references {
            if let Some(object) = reference.bind(py).upgrade() {
                crate::python_support_module(py)
                    .and_then(|module| module.call_method1("_restrict_sequence", (object,)))
                    .map_err(format_error)?;
            }
        }
        Ok(())
    })
}

// Kept in sync with the static stub writer without loading a Python
// interpreter. Lifecycle, descriptor and attribute hooks are not forwarded.
pub(super) static SPECIAL_METHODS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    include_str!("../../../../stdlib/python/slots.txt")
        .split_ascii_whitespace()
        .collect()
});

pub(super) fn wrap_instance(
    py: Python<'_>,
    value: &Value,
    handle: Handle,
) -> PyResult<(Py<PyAny>, bool)> {
    let iterator = value.implements_interface("Iterator");
    let callable = value.is_callable();
    let sized = value.host_has_method("__len__");
    let read = value.host_has_method("__getitem__");
    let write = value.host_has_method("__setitem__");
    let sequence = sized && read && value.host_accepts_integer_subscript();
    let watch = sequence && value.host_watch_subscript(refresh_subscript);
    let iterable =
        !iterator && (value.implements_interface("Iterable") || value.host_has_method("__iter__"));

    let protocols = value.host_protocols(&SPECIAL_METHODS);
    // Plain data, ordinary callables and iterators need no Python subclass.
    if !(sized || read || write || iterable) && protocols.is_empty() {
        if iterator && !callable {
            return Ok((Py::new(py, (UIterator, UObject(handle)))?.into_any(), false));
        }
        if !iterator {
            let object = if callable {
                Py::new(py, (UCallableObject, UObject(handle)))?.into_any()
            } else {
                Py::new(py, UObject(handle))?.into_any()
            };
            return Ok((object, false));
        }
    }
    let base = if iterator {
        py.get_type::<UIterator>()
    } else {
        py.get_type::<UObject>()
    };
    let slots = (callable, sized, read, write, iterable, sequence, watch);
    let support = crate::python_support_module(py)?;
    let ty = support.call_method1("_protocol_type", (base, slots))?;
    let mut object = ty.call1((Bound::new(py, ObjectTicket(Some(handle)))?,))?;
    if !protocols.is_empty() {
        VIEWS.get_or_try_init(py, || -> PyResult<_> {
            let base = support.getattr("_View")?.cast_into::<PyType>()?;
            let slot = support.getattr("_view_owner")?;
            Ok(ViewAccess {
                base: base.unbind(),
                slot: slot.unbind(),
            })
        })?;
        let layers = protocols
            .into_iter()
            .map(|layer| {
                let shape = (
                    layer.callable,
                    layer.sized,
                    layer.read,
                    layer.write,
                    layer.iterable,
                    layer.iterator,
                );
                (layer.id, layer.names, shape)
            })
            .collect::<Vec<_>>();
        object = support.call_method1("_with_operations", (object, layers, sequence, watch))?;
    }
    Ok((object.unbind(), watch))
}

// Read only the slot on a real bridge-generated Python view. Ordinary host
// objects can implement arbitrary __getattr__ and __class__ hooks, neither
// of which should run during argument conversion or instance checks.
struct ViewAccess {
    base: Py<PyType>,
    slot: Py<PyAny>,
}
static VIEWS: pyo3::sync::PyOnceLock<ViewAccess> = pyo3::sync::PyOnceLock::new();

pub(super) fn native_object<'py>(
    object: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, UObject>>> {
    if let Ok(instance) = object.cast::<UObject>() {
        return Ok(Some(instance.clone()));
    }
    let py = object.py();
    if let Some(view) = VIEWS.get(py)
        && object.get_type().is_subclass(view.base.bind(py))?
    {
        let owner = view.slot.bind(py).call_method1("__get__", (object,))?;
        return Ok(Some(owner.cast_into::<UObject>()?));
    }
    Ok(None)
}
