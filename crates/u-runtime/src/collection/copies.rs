//! Explicit copies have two different ownership contracts. A shallow copy
//! owns only the outer collection. A deep copy also duplicates mutable U
//! objects, including repeated references and cycles through their fields.
use super::*;

// Install an empty allocation before following its edges. The worklist
// keeps long object chains off the Rust stack. Only inline tuples and enum
// payloads recurse, and those obey the ordinary value nesting bound.
#[derive(Default)]
struct CopyGraph {
    seen: HashMap<usize, Value>,
    pending: Vec<(Value, Value)>,
}

impl CopyGraph {
    fn duplicate(&mut self, value: &Value) -> Value {
        let mut copy = value.clone();
        self.detach(&mut copy);
        copy
    }

    // A staged value already owns its strings and inline tuple/tag storage.
    // Only mutable allocations require new storage and an identity mapping.
    fn detach(&mut self, value: &mut Value) {
        let id = match value {
            Value::Array(a) => Rc::as_ptr(a) as usize,
            Value::View(view) => view.id(),
            Value::Dict(d) => Rc::as_ptr(d) as usize,
            Value::Instance(object) => Rc::as_ptr(object) as usize,
            Value::Tuple(fields) | Value::Tag(_, fields, ..) => {
                fields.iter_mut().for_each(|field| self.detach(field));
                return;
            }
            // References, functions, cursors and opaque host handles refer
            // to existing resources even inside a deep copy.
            _ => return,
        };
        if let Some(copy) = self.seen.get(&id) {
            *value = copy.clone();
            return;
        }
        let copy = match value {
            Value::Array(_) | Value::View(_) => Value::Array(Rc::default()),
            Value::Dict(_) => Value::Dict(Rc::default()),
            Value::Instance(object) => {
                let object = object.borrow();
                if object.class.is_callable() || object.class.implements("Iterator") {
                    return;
                }
                Value::Instance(Rc::new(RefCell::new(Instance {
                    class: object.class.clone(),
                    parameters: object.parameters.clone(),
                    fields: HashMap::new(),
                    // Only the original instance has been exported.
                    on_specialize: None,
                })))
            }
            _ => unreachable!("mutable allocation"),
        };
        let original = std::mem::replace(value, copy.clone());
        self.seen.insert(id, copy.clone());
        self.pending.push((original, copy));
    }

    fn fill(&mut self, session: &Session) -> Result<(), String> {
        while let Some((source, copy)) = self.pending.pop() {
            match (&source, &copy) {
                (Value::View(view), Value::Array(to)) => {
                    let mut items = view.snapshot()?;
                    for item in &mut items {
                        self.detach(item);
                    }
                    *to.borrow_mut() = items;
                }
                (Value::Array(from), Value::Array(to)) => {
                    let items = from.borrow().iter().map(|v| self.duplicate(v)).collect();
                    *to.borrow_mut() = items;
                }
                (Value::Dict(from), Value::Dict(to)) => {
                    let items = from
                        .borrow()
                        .iter()
                        .map(|(key, v)| (key.clone(), self.duplicate(v)))
                        .collect();
                    *to.borrow_mut() = items;
                }
                (Value::Instance(from), Value::Instance(to)) => {
                    let from = from.borrow();
                    let mut fields = HashMap::with_capacity(from.fields.len());
                    for (name, cell) in &from.fields {
                        let field = cell.borrow();
                        field.value.check_depth()?;
                        let binding = Binding {
                            value: self.duplicate(&field.value),
                            constant: field.constant,
                            dynamic_import: field.dynamic_import,
                            annotation: field.annotation.clone(),
                        };
                        fields.insert(name.clone(), Rc::new(RefCell::new(binding)));
                    }
                    to.borrow_mut().fields = fields;
                    continue;
                }
                _ => unreachable!("matching allocation"),
            }
            session.types.inherit(&source, &copy);
        }
        Ok(())
    }

    fn finish(mut self, session: &Session) -> Result<(), String> {
        let result = self.fill(session);
        // A safepoint may run finalizers. Release all borrows before tracking
        // the new graph, including any partial cycles on an error.
        session
            .heap
            .track_rooted(self.seen.values().filter_map(|value| match value {
                Value::Instance(instance) => Some(instance),
                _ => None,
            }));
        result
    }
}

impl Session {
    fn duplicate_graph(&self, source: &Value) -> Result<Value, String> {
        let mut graph = CopyGraph::default();
        let copy = graph.duplicate(source);
        graph.finish(self)?;
        Ok(copy)
    }

    /// Each ordinary U parameter owns its data. Use the fast native path
    /// unless a class instance requires preserving shared or cyclic fields.
    /// Explicit references, cursors and callbacks keep their targets.
    pub(crate) fn parameter_value(&self, mut value: Value) -> Result<Value, String> {
        if matches!(value, Value::Instance(_)) || value.has_value_children() {
            if value.check_argument()? {
                return self.duplicate_graph(&value);
            }
            value.detach();
        }
        Ok(value)
    }

    pub(crate) fn view_array(&self, view: &ArrayView) -> Result<Array, String> {
        let array = Rc::new(RefCell::new(view.snapshot()?));
        self.types.inherit_view(&view.source, &array);
        Ok(array)
    }

    pub(super) fn copy_collection(&self, source: &Value, name: &str) -> Result<Value, String> {
        if name == "as_reversed" {
            let view = match source {
                Value::Array(a) => ArrayView::new(ViewSource::Array(a.clone()), &self.slots),
                Value::View(v) => v.clone(),
                _ => unreachable!("linked array method"),
            };
            return Ok(Value::View(view.reversed()));
        }
        let result = if name == "deep_copy" {
            source.check_depth()?;
            self.duplicate_graph(source)?
        } else {
            let result = match source {
                Value::Array(a) => Value::Array(Rc::new(RefCell::new(a.borrow().clone()))),
                Value::View(view) => view.materialize()?,
                Value::Dict(d) => Value::Dict(Rc::new(RefCell::new(d.borrow().clone()))),
                _ => unreachable!("linked collection method"),
            };
            self.types.inherit(source, &result);
            result
        };
        if name == "to_reversed"
            && let Value::Array(items) = &result
        {
            items.borrow_mut().reverse();
        }
        Ok(result)
    }

    pub(super) fn dict_projection(&self, dict: &Dict, name: &str) -> Result<Value, String> {
        let source = match name {
            "to_values" | "as_values" => Some(ViewSource::Values(dict.clone())),
            "to_items" | "as_items" => Some(ViewSource::Items(dict.clone())),
            _ => None,
        };
        if matches!(name, "as_values" | "as_items") {
            let owner = source.expect("linked dictionary view");
            return Ok(Value::View(ArrayView::new(owner, &self.slots)));
        }
        // A snapshot needs neither a slot watch nor a permutation.
        let entries = dict.borrow();
        let items = match name {
            "to_keys" | "keys" => entries.keys().map(value_for_key).collect(),
            "to_values" => entries.values().cloned().collect(),
            "values" => entries.values().map(copy).collect(),
            "to_items" | "items" => {
                let snapshot = if name == "to_items" {
                    Value::clone
                } else {
                    copy
                };
                entries
                    .iter()
                    .map(|(key, value)| Value::Tuple(vec![value_for_key(key), snapshot(value)]))
                    .collect()
            }
            _ => unreachable!("linked dictionary projection"),
        };
        drop(entries);
        let array = Rc::new(RefCell::new(items));
        if let Some(source) = source {
            self.types.inherit_view(&source, &array);
        }
        Ok(Value::Array(array))
    }
}
