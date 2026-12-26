//! Only exact built-in values are extracted. Numeric protocols (__float__,
//! __index__, etc.) are conversions, not evidence of a primitive type.
use crate::{PythonHandle, PythonValue, callback, format_error, nominal};
use indexmap::IndexMap;
use pyo3::{
    prelude::*,
    types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyModule, PySlice, PyString, PyTuple, PyType},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};
use u_runtime::{
    Key, Value,
    foreign::{CallbackContext, ContainerKind, SnapshotError},
};

const MAX_DEPTH: usize = 64;
pub(super) const MAX_NODES: usize = 1_000_000;
const LIMIT: &str = "U arguments exceed the Python conversion limit of one million values";

pub(crate) fn opaque(value: Bound<'_, PyAny>) -> Value {
    retain(value, None)
}

pub(crate) fn imported(value: Bound<'_, PyAny>) -> PyResult<Value> {
    if value.is_instance_of::<PyModule>() || value.is_instance_of::<PyType>() {
        return Ok(Value::Foreign(Rc::new(PythonHandle {
            value: PythonValue {
                object: value.unbind(),
                owner: None,
            },
            annotations: nominal::ImportCache::default(),
        })));
    }
    from_python(value, None)
}

fn retain(value: Bound<'_, PyAny>, context: Option<&CallbackContext>) -> Value {
    Value::Foreign(
        PythonValue {
            object: value.unbind(),
            owner: context.cloned(),
        }
        .plain(),
    )
}

/// A one-hop instruction to keep the Python handle even for a built-in.
#[pyclass(frozen)]
pub(crate) struct Keep(pub Py<PyAny>);

/// Preserve nested storage in a retained mapping expansion or on the
/// path to a writable Python location. Ordinary value reads still copy.
pub(super) fn keep_container(
    value: Bound<'_, PyAny>,
    context: Option<&CallbackContext>,
) -> PyResult<Value> {
    if value.is_exact_instance_of::<PyList>()
        || value.is_exact_instance_of::<PyDict>()
        || value.is_exact_instance_of::<PyTuple>()
    {
        Ok(retain(value, context))
    } else {
        from_python(value, context)
    }
}

pub(crate) fn from_python(
    value: Bound<'_, PyAny>,
    context: Option<&CallbackContext>,
) -> PyResult<Value> {
    let mut state = Conversion::new(context, Sharing::Preserve);
    let converted = state.convert(&value, 0);
    if let Some(error) = state.error {
        return Err(error);
    }
    Ok(converted.unwrap_or_else(|| retain(value, context)))
}

pub(super) fn container_snapshot(
    value: &Bound<'_, PyAny>,
    kind: ContainerKind,
    context: &CallbackContext,
) -> Result<Value, SnapshotError> {
    let exact = match kind {
        ContainerKind::Array => value.is_exact_instance_of::<PyList>(),
        ContainerKind::Tuple => value.is_exact_instance_of::<PyTuple>(),
        ContainerKind::Dict => value.is_exact_instance_of::<PyDict>(),
    };
    if !exact {
        return Err(SnapshotError::Unsupported);
    }
    let mut state = Conversion::new(Some(context), Sharing::Copy);
    let result = state.convert(value, 0);
    if let Some(error) = state.error {
        return Err(SnapshotError::Host(format_error(error)));
    }
    result.ok_or(SnapshotError::Rejected(state.reason))
}

#[derive(PartialEq, Eq)]
enum Sharing {
    /// Any repeated container keeps the entire graph in Python.
    Preserve,
    /// A typed native value needs independent copies of shared rows.
    Copy,
}

struct Conversion<'a> {
    context: Option<&'a CallbackContext>,
    error: Option<PyErr>,
    seen: Option<HashSet<usize>>,
    remaining: usize,
    sharing: Sharing,
    reason: &'static str,
}

impl<'a> Conversion<'a> {
    fn new(context: Option<&'a CallbackContext>, sharing: Sharing) -> Self {
        Self {
            context,
            sharing,
            seen: None,
            remaining: MAX_NODES,
            error: None,
            reason: "unsupported Python value",
        }
    }

    fn reject(&mut self, reason: &'static str) -> Option<Value> {
        self.reason = reason;
        None
    }

    const EXHAUSTED: &'static str =
        "Python container exceeds the conversion limit of one million values";

    #[inline(always)]
    fn convert(&mut self, object: &Bound<'_, PyAny>, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return self.reject("Python container exceeds the conversion depth limit of 64");
        }
        if self.remaining == 0 {
            return self.reject(Self::EXHAUSTED);
        }
        self.remaining -= 1;
        if let Ok(number) = object.cast_exact::<PyInt>() {
            return Some(
                number
                    .extract::<i64>()
                    .map(Value::Int)
                    .unwrap_or_else(|_| retain(object.clone(), self.context)),
            );
        }
        if let Ok(number) = object.cast_exact::<PyFloat>() {
            return Some(Value::Float(number.value()));
        }
        if let Ok(flag) = object.cast_exact::<PyBool>() {
            return Some(Value::Bool(flag.is_true()));
        }
        if object.is_none() {
            return Some(Value::Unit);
        }
        self.non_numeric(object, depth)
    }

    fn non_numeric(&mut self, object: &Bound<'_, PyAny>, depth: usize) -> Option<Value> {
        if let Ok(text) = object.cast_exact::<PyString>() {
            return match text.to_str() {
                Ok(text) => Some(Value::Str(text.to_owned())),
                Err(_) => self.reject("Python str not representable as UTF-8"),
            };
        }
        let list = object.cast_exact::<PyList>().ok();
        let tuple = object.cast_exact::<PyTuple>().ok();
        let mapping = object.cast_exact::<PyDict>().ok();
        if list.is_none() && tuple.is_none() && mapping.is_none() {
            // A raw result can also arrive inside a status pair, or from
            // an iterator. Keep is consumed exactly once at this boundary.
            if let Ok(kept) = object.cast_exact::<Keep>() {
                let value = kept.get().0.bind(object.py());
                if self.sharing == Sharing::Copy {
                    // Do not restart the depth/node budget at a nested marker.
                    return self.convert(value, depth + 1);
                }
                return Some(retain(value.clone(), self.context));
            }
            if let Some(context) = self.context {
                match callback::unwrap_object(object, context) {
                    Ok(Some(value)) => return Some(value),
                    Ok(None) => {}
                    Err(error) => {
                        self.error = Some(error);
                        return None;
                    }
                }
            }
            return Some(retain(object.clone(), self.context));
        }
        let id = object.as_ptr() as usize;
        if !self.seen.get_or_insert_with(HashSet::new).insert(id) {
            return self.reject("cyclic Python container");
        }
        if object.len().ok()? > self.remaining {
            return self.reject(Self::EXHAUSTED);
        }
        let value = if let Some(items) = list {
            // Resolving an embedded callback can release an expired owner,
            // whose Python finalizers are free to mutate the source list.
            let values = self.sequence(&items.to_tuple(), depth)?;
            Value::Array(Rc::new(RefCell::new(values)))
        } else if let Some(items) = tuple {
            Value::Tuple(self.sequence(items, depth)?)
        } else {
            self.mapping(mapping?, depth)?
        };
        if self.sharing == Sharing::Copy {
            // Only the active path detects cycles. Never refund the work
            // spent on a subtree; a compact DAG may expand exponentially.
            self.seen.as_mut()?.remove(&id);
        }
        Some(value)
    }

    fn mapping(&mut self, mapping: &Bound<'_, PyDict>, depth: usize) -> Option<Value> {
        if mapping.len() > self.remaining / 2 {
            return self.reject(Self::EXHAUSTED);
        }
        let mut result = IndexMap::with_capacity(mapping.len().min(8192));
        // PyDict iteration requires a stable key set. End the iterator
        // before an element can trigger a reentrant Python finalizer.
        let entries = mapping.iter().collect::<Vec<_>>();
        for (key, value) in &entries {
            let key = match self.convert(key, depth + 1)? {
                Value::Int(i) => Key::I(i),
                Value::Bool(b) => Key::B(b),
                Value::Str(s) => Key::S(s),
                _ => return self.reject("Python dictionary key must be int, bool or str"),
            };
            result.insert(key, self.convert(value, depth + 1)?);
        }
        Some(Value::Dict(Rc::new(RefCell::new(result))))
    }

    fn sequence(&mut self, items: &Bound<'_, PyTuple>, depth: usize) -> Option<Vec<Value>> {
        let mut values = Vec::with_capacity(items.len().min(8192));
        // A tuple owns all its elements even if a nested conversion re-enters
        // Python. The immutable snapshot makes per-item clones unnecessary.
        for item in items.iter_borrowed() {
            values.push(self.convert(&item, depth + 1)?);
        }
        Some(values)
    }
}

pub(crate) fn to_python(
    py: Python<'_>,
    value: &Value,
    context: Option<&CallbackContext>,
) -> Result<Py<PyAny>, String> {
    ToPython::new(py, context).convert(value)
}

#[inline]
fn scalar(py: Python<'_>, value: &Value) -> Option<Py<PyAny>> {
    Some(match value {
        Value::Int(value) => value.into_pyobject(py).unwrap().unbind().into_any(),
        Value::Float(value) => value.into_pyobject(py).unwrap().unbind().into_any(),
        Value::Bool(value) => PyBool::new(py, *value).to_owned().unbind().into_any(),
        Value::Str(value) => value.into_pyobject(py).unwrap().unbind().into_any(),
        Value::Unit => py.None(),
        _ => return None,
    })
}

type Converted = HashMap<*const (), (Value, Py<PyAny>)>;

/// One conversion context per call, shared by positional and named values.
/// U copies arrays at value boundaries. If the host supplies shared storage
/// directly, preserve the graph instead of recursively duplicating subtrees.
pub(crate) struct ToPython<'py, 'a> {
    py: Python<'py>,
    context: Option<&'a CallbackContext>,
    // Keep each source Rc alive. A reentrant mutation can remove a nested
    // container and allow its address to be reused before this call ends.
    objects: Option<Converted>,
    remaining: usize,
}
impl<'py, 'a> ToPython<'py, 'a> {
    pub fn new(py: Python<'py>, context: Option<&'a CallbackContext>) -> Self {
        Self {
            py,
            context,
            objects: None,
            remaining: MAX_NODES,
        }
    }
    pub fn convert(&mut self, value: &Value) -> Result<Py<PyAny>, String> {
        self.visit(value, 0)
    }
    /// Convert siblings using the same memo table and node budget as the
    /// enclosing call. Short tuples cover multidimensional indices and the
    /// positional prefix of most calls that also supply keyword arguments.
    pub(super) fn tuple(
        &mut self,
        values: &[Value],
        depth: usize,
    ) -> Result<Bound<'py, PyTuple>, String> {
        let py = self.py;
        let mut arg = |v| self.visit(v, depth);
        match values {
            [] => return Ok(PyTuple::empty(py)),
            [a] => (arg(a)?,).into_pyobject(py),
            [a, b] => (arg(a)?, arg(b)?).into_pyobject(py),
            [a, b, c] => (arg(a)?, arg(b)?, arg(c)?).into_pyobject(py),
            [a, b, c, d] => (arg(a)?, arg(b)?, arg(c)?, arg(d)?).into_pyobject(py),
            _ => PyTuple::new(py, values.iter().map(arg).collect::<Result<Vec<_>, _>>()?),
        }
        .map_err(format_error)
    }
    fn visit(&mut self, value: &Value, depth: usize) -> Result<Py<PyAny>, String> {
        if depth > MAX_DEPTH {
            return Err("U value exceeds Python conversion depth".into());
        }
        if self.remaining == 0 {
            return Err(LIMIT.into());
        }
        if let Value::View(view) = value {
            // Host calls receive a list snapshot, including a fresh view
            // returned directly from a U callback.
            let array = Value::Array(Rc::new(RefCell::new(view.snapshot()?)));
            return self.visit(&array, depth);
        }
        self.remaining -= 1;
        let py = self.py;
        if let Some(object) = scalar(py, value) {
            return Ok(object);
        }
        let key = match value {
            Value::Array(v) => Some(Rc::as_ptr(v).cast()),
            Value::Dict(v) => Some(Rc::as_ptr(v).cast()),
            _ => None,
        };
        if let Some(key) = key
            && let Some((_, object)) = self.objects.as_ref().and_then(|objects| objects.get(&key))
        {
            return Ok(object.clone_ref(py));
        }
        let object = match value {
            Value::Ellipsis => py.Ellipsis(),
            // Subscript syntax creates an actual slice, independent of any
            // rebinding of builtins.slice. Do not force __index__ on bounds.
            Value::Slice {
                start: None,
                stop: None,
                step: None,
            } => PySlice::full(py).unbind().into_any(),
            Value::Slice { start, stop, step } => {
                let mut arg = |item: &Option<Box<Value>>| {
                    item.as_deref()
                        .map_or_else(|| Ok(py.None()), |v| self.visit(v, depth + 1))
                };
                py.get_type::<PySlice>()
                    .call1((arg(start)?, arg(stop)?, arg(step)?))
                    .map_err(format_error)?
                    .unbind()
            }
            Value::Array(values) => {
                let values = values.try_borrow().map_err(|_| "array is being modified")?;
                if values.len() > self.remaining {
                    return Err(LIMIT.into());
                }
                // Only untracked built-ins are created under this borrow.
                // Creating a Python list can run GC and arbitrary finalizers.
                if depth < MAX_DEPTH
                    && values.iter().all(|v| {
                        matches!(
                            v,
                            Value::Int(_)
                                | Value::Float(_)
                                | Value::Bool(_)
                                | Value::Str(_)
                                | Value::Unit
                        )
                    })
                {
                    self.remaining -= values.len();
                    let items = values
                        .iter()
                        .map(|v| scalar(py, v).expect("scalar buffer"))
                        .collect::<Vec<_>>();
                    drop(values);
                    let list = PyList::new(py, items).map_err(format_error)?;
                    if let Some(key) = key {
                        self.objects
                            .get_or_insert_with(HashMap::new)
                            .insert(key, (value.clone(), list.clone().unbind().into_any()));
                    }
                    return Ok(list.unbind().into_any());
                }
                // Shallow snapshots preserve aliasing and cycles while leaving
                // the original storage free for reentrant U/Python calls.
                let items = values.to_vec();
                drop(values);
                let list = PyList::empty(py);
                if let Some(key) = key {
                    self.objects
                        .get_or_insert_with(HashMap::new)
                        .insert(key, (value.clone(), list.clone().unbind().into_any()));
                }
                for item in &items {
                    list.append(self.visit(item, depth + 1)?)
                        .map_err(format_error)?;
                }
                list.unbind().into_any()
            }
            Value::Tuple(values) => self.tuple(values, depth + 1)?.unbind().into_any(),
            Value::Dict(values) => {
                let entries = {
                    let values = values
                        .try_borrow()
                        .map_err(|_| "dictionary is being modified")?;
                    if values.len() > self.remaining / 2 {
                        return Err(LIMIT.into());
                    }
                    values
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect::<Vec<_>>()
                };
                let dict = PyDict::new(py);
                if let Some(key) = key {
                    self.objects
                        .get_or_insert_with(HashMap::new)
                        .insert(key, (value.clone(), dict.clone().unbind().into_any()));
                }
                for (key, value) in entries {
                    let key = match key {
                        Key::I(i) => self.visit(&Value::Int(i), depth + 1)?,
                        Key::B(b) => self.visit(&Value::Bool(b), depth + 1)?,
                        Key::S(s) => self.visit(&Value::Str(s), depth + 1)?,
                    };
                    if dict.contains(&key).map_err(format_error)? {
                        return Err("distinct U keys collide in Python (boolean and integer dictionary keys compare equal)".into());
                    }
                    dict.set_item(key, self.visit(&value, depth + 1)?)
                        .map_err(format_error)?;
                }
                dict.unbind().into_any()
            }
            Value::Foreign(value) => value
                .as_any()
                .downcast_ref::<PythonValue>()
                .ok_or("cannot pass a value from another backend to Python")?
                .object
                .clone_ref(py),
            value
                if value.is_callable()
                    || matches!(
                        value,
                        Value::Instance(_)
                            | Value::Tag(..)
                            | Value::Iterator(_)
                            | Value::Enum(_)
                            | Value::Interface(_)
                    ) =>
            {
                callback::wrap(
                    py,
                    value,
                    self.context
                        .ok_or("a U object or callback requires a live interpreter")?,
                )?
            }
            Value::Ref(_) => {
                return Err("dereference a U reference before passing it to Python".into());
            }
            _ => return Err("cannot convert this U value to Python".into()),
        };
        Ok(object)
    }
}
