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
            Value::Array(_) => Value::Array(Rc::default()),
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
        for value in self.seen.values() {
            if let Value::Instance(instance) = value {
                session.heap.track(instance);
            }
        }
        result
    }
}

impl Session {
    /// Sorting and dictionary projections already allocated their result.
    /// Reuse those slots instead of allocating a second array of every row.
    pub(crate) fn detach_projected_array(
        &self,
        array: Array,
        ordered_from: Option<&Array>,
    ) -> Result<Value, String> {
        let result = Value::Array(array.clone());
        let mut graph = CopyGraph::default();
        // An object referring back to the receiver must see the sorted copy,
        // just as it would see the reversed copy after to_reversed.
        if let Some(original) = ordered_from {
            // A key can remove a row, then put the receiver inside that
            // row via a shallow alias. Redirecting that edge would close a
            // native value cycle. Check before constructing any new edges.
            for item in array.borrow().iter() {
                item.check_destination(original)?;
            }
            graph
                .seen
                .insert(Rc::as_ptr(original) as usize, result.clone());
        } else {
            result.check_depth()?;
        }
        for item in array.borrow_mut().iter_mut() {
            graph.detach(item);
        }
        graph.finish(self)?;
        Ok(result)
    }

    pub(super) fn copy_collection(&self, source: &Value, name: &str) -> Result<Value, String> {
        let result = if matches!(name, "deep_copy" | "to_reversed") {
            source.check_depth()?;
            let mut graph = CopyGraph::default();
            let copy = graph.duplicate(source);
            graph.finish(self)?;
            copy
        } else {
            let result = match source {
                Value::Array(a) => Value::Array(Rc::new(RefCell::new(a.borrow().clone()))),
                Value::Dict(d) => Value::Dict(Rc::new(RefCell::new(d.borrow().clone()))),
                _ => unreachable!("linked collection method"),
            };
            self.types.inherit(source, &result);
            result
        };
        if matches!(name, "as_reversed" | "to_reversed")
            && let Value::Array(items) = &result
        {
            items.borrow_mut().reverse();
        }
        Ok(result)
    }

    pub(super) fn dict_projection(&self, dict: &Dict, name: &str) -> Result<Value, String> {
        // Keep legacy snapshots on the ordinary U copy path. Both families
        // of explicit projections start by retaining the original children.
        let project = |value: &Value| match name {
            "values" | "items" => copy(value),
            _ => value.clone(),
        };
        let items = {
            let entries = dict.borrow();
            match name {
                "to_keys" | "keys" => entries.keys().map(value_for_key).collect(),
                "as_values" | "to_values" | "values" => entries.values().map(project).collect(),
                _ => entries
                    .iter()
                    .map(|(key, value)| Value::Tuple(vec![value_for_key(key), project(value)]))
                    .collect(),
            }
        };
        let result = Rc::new(RefCell::new(items));
        match name {
            "to_values" | "to_items" => self.detach_projected_array(result, None),
            _ => Ok(Value::Array(result)),
        }
    }
}
