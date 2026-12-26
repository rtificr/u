//! Static, weak Python class identities for explicit U type boundaries.
//! Type probing is also used while considering union alternatives. Never run
//! a user's descriptor, import hook, conversion or instance-check protocol.
use crate::PythonValue;
use pyo3::{
    prelude::*,
    types::{
        PyBool, PyDict, PyFloat, PyInt, PyList, PyModule, PySlice, PyString, PyTuple, PyType,
        PyWeakrefReference,
    },
};
use std::{
    any::Any,
    cell::{OnceCell, RefCell},
    rc::Rc,
};
use u_runtime::{Value, foreign::ForeignType};

type WeakObject = Py<PyWeakrefReference>;

pub(super) trait Lookup: Any {
    fn lookup(&self, root: &PythonValue, path: &[&str]) -> Rc<dyn ForeignType>;
}

impl Lookup for () {
    fn lookup(&self, root: &PythonValue, path: &[&str]) -> Rc<dyn ForeignType> {
        capture(root, path)
    }
}

// The owning interpreter caches each imported root. Keep only weak type
// tokens for the explicit paths actually requested on that root.
#[derive(Default)]
pub(super) struct ImportCache(RefCell<Vec<Annotation>>);

struct Annotation {
    path: Vec<String>,
    token: Rc<dyn ForeignType>,
}

impl Lookup for ImportCache {
    fn lookup(&self, root: &PythonValue, path: &[&str]) -> Rc<dyn ForeignType> {
        if let Some(entry) = self.0.borrow().iter().find(|entry| entry.path == path) {
            return entry.token.clone();
        }
        let token = capture(root, path);
        self.0.borrow_mut().push(Annotation {
            path: path.iter().map(|s| (*s).to_owned()).collect(),
            token: token.clone(),
        });
        token
    }
}

enum PythonType {
    Class(WeakObject),
    // A package may publish another class or submodule later, e.g. when
    // explicitly imported. Once resolved, a hint never silently rebinds.
    Pending {
        owner: WeakObject,
        path: Vec<String>,
        resolved: OnceCell<WeakObject>,
    },
    Invalid(String),
}

fn weak(value: &Bound<'_, PyAny>) -> Result<WeakObject, String> {
    PyWeakrefReference::new(value)
        .map(Bound::unbind)
        .map_err(|_| "cannot retain a weak identity for this Python annotation".into())
}

// Even a dict lookup can run an arbitrary key's __eq__ on a hash collision.
// Compare only exact Python strings, without hashing or converting other keys.
fn is_name(key: &Bound<'_, PyAny>, name: &str) -> bool {
    key.cast_exact::<PyString>()
        .ok()
        .and_then(|s| s.to_str().ok())
        == Some(name)
}

fn class_member<'py>(
    class: &Bound<'py, PyType>,
    name: &str,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    // Read the built-in type namespace descriptor directly. Accessing
    // class.__dict__ or class.__mro__ can call arbitrary metaclass hooks.
    let descriptor = class
        .py()
        .get_type::<PyType>()
        .getattr("__dict__")?
        .get_item("__dict__")?;
    for base in class.mro().iter() {
        let namespace = descriptor.call_method1("__get__", (base,))?;
        for pair in namespace.call_method0("items")?.try_iter()? {
            let pair = pair?.cast_into::<PyTuple>()?;
            if is_name(&pair.get_item(0)?, name) {
                return pair.get_item(1).map(Some);
            }
        }
    }
    Ok(None)
}

/// Return the longest already materialized prefix. Missing names are kept
/// pending. No module __getattr__ or Python import is attempted here.
fn locate<'py>(
    mut owner: Bound<'py, PyAny>,
    path: &[impl AsRef<str>],
) -> Result<(Bound<'py, PyAny>, usize), String> {
    for (index, part) in path.iter().enumerate() {
        let name = part.as_ref();
        let child = if let Ok(module) = owner.cast::<PyModule>() {
            module
                .dict()
                .iter()
                .find_map(|(key, item)| is_name(&key, name).then_some(item))
        } else if let Ok(class) = owner.cast::<PyType>() {
            class_member(class, name)
                .map_err(|_| format!("cannot inspect Python class member '{name}'"))?
        } else {
            return Err(format!("expected a Python module or class before '{name}'"));
        };
        let Some(child) = child else {
            return Ok((owner, index));
        };
        owner = child;
    }
    Ok((owner, path.len()))
}

fn class_weak(value: &Bound<'_, PyAny>) -> Result<WeakObject, String> {
    if !value.is_instance_of::<PyType>() {
        return Err("Python annotation must refer to a class".into());
    }
    weak(value)
}

fn capture(value: &PythonValue, path: &[&str]) -> Rc<dyn ForeignType> {
    let token = Python::attach(|py| {
        let (target, consumed) = locate(value.object.bind(py).clone(), path)?;
        if consumed == path.len() {
            return class_weak(&target).map(PythonType::Class);
        }
        Ok(PythonType::Pending {
            owner: weak(&target)?,
            path: path[consumed..].iter().map(|s| (*s).to_owned()).collect(),
            resolved: OnceCell::new(),
        })
    });
    Rc::new(token.unwrap_or_else(PythonType::Invalid))
}

impl PythonType {
    fn resolve<'py>(&self, py: Python<'py>) -> Result<Bound<'py, PyAny>, String> {
        let reference = match self {
            Self::Invalid(error) => return Err(error.clone()),
            Self::Class(reference) => reference,
            Self::Pending {
                owner,
                path,
                resolved,
            } => {
                if let Some(reference) = resolved.get() {
                    reference
                } else {
                    let root = owner
                        .bind(py)
                        .upgrade()
                        .ok_or("Python annotation namespace has expired")?;
                    let (target, consumed) = locate(root, path)?;
                    if consumed < path.len() {
                        return Err(format!(
                            "Python annotation member '{}' is unavailable. Import lazy classes explicitly",
                            path[consumed]
                        ));
                    }
                    let reference = class_weak(&target)?;
                    resolved.get_or_init(|| reference)
                }
            }
        };
        reference
            .bind(py)
            .upgrade()
            .ok_or_else(|| "Python annotation class has expired".into())
    }
}

// Ordinary Python builtins are unboxed when crossing into U. Recover only
// their class for comparison, never materialize or convert the value.
fn actual_type<'py>(py: Python<'py>, candidate: &Value) -> Option<Bound<'py, PyType>> {
    Some(match candidate {
        Value::Foreign(value) => value
            .as_any()
            .downcast_ref::<PythonValue>()?
            .object
            .bind(py)
            .get_type(),
        Value::Unit => py.None().bind(py).get_type(),
        Value::Bool(_) => py.get_type::<PyBool>(),
        Value::Int(_) => py.get_type::<PyInt>(),
        Value::Float(_) => py.get_type::<PyFloat>(),
        Value::Str(_) => py.get_type::<PyString>(),
        Value::Array(_) | Value::View(_) => py.get_type::<PyList>(),
        Value::Tuple(_) => py.get_type::<PyTuple>(),
        Value::Dict(_) => py.get_type::<PyDict>(),
        Value::Ellipsis => py.Ellipsis().bind(py).get_type(),
        Value::Slice { .. } => py.get_type::<PySlice>(),
        _ => return None,
    })
}

impl ForeignType for PythonType {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn same(&self, other: &dyn ForeignType) -> bool {
        let Some(other) = other.as_any().downcast_ref::<Self>() else {
            return false;
        };
        std::ptr::eq(self, other)
            || Python::attach(
                |py| matches!((self.resolve(py),other.resolve(py)), (Ok(a),Ok(b)) if a.is(&b)),
            )
    }

    fn accepts(&self, value: &Value) -> Result<bool, String> {
        Python::attach(|py| {
            let expected = self.resolve(py)?;
            Ok(actual_type(py, value)
                .is_some_and(|actual| actual.mro().iter().any(|base| base.is(&expected))))
        })
    }
}

#[cfg(test)]
mod tests;
