use super::*;
use place::index;

/// A direct write adds its destination to the value's nesting depth.
/// Check only the incoming item. Narrowing can materialize a host container,
/// so the result must also fit before we change a slot or invalidate aliases.
pub(super) fn stored_item<T>(
    target: &Rc<RefCell<T>>,
    value: Value,
    narrow: impl FnOnce(Value) -> Result<Value, String>,
) -> Result<Value, String> {
    value.check_depth_at(1)?;
    let value = narrow(value)?;
    value.check_destination(target)?;
    Ok(value)
}

#[derive(Clone, Copy)]
pub(super) struct MethodSite<'a> {
    pub source: &'a Source,
    pub span: &'a Span,
    pub first_span: &'a Span,
    pub result_use: call::ResultUse,
}

impl call::ResultUse {
    fn entry(self, value: &Value) -> Value {
        // The next member/subscript can see this slot as if it were
        // reached by indexing. Ordinary reads still detach recursively.
        match self {
            call::ResultUse::Receiver | call::ResultUse::ShallowReceiver => value.clone(),
            call::ResultUse::Value => copy(value),
        }
    }
}

fn read_entry(
    dict: &Dict,
    key: &Key,
    result_use: call::ResultUse,
) -> Result<Option<Value>, String> {
    let entries = dict.borrow();
    let Some(stored) = entries.get(key) else {
        return Ok(None);
    };
    if result_use != call::ResultUse::ShallowReceiver
        || !matches!(stored, Value::Array(_) | Value::Dict(_))
    {
        stored.check_depth()?;
    }
    Ok(Some(result_use.entry(stored)))
}

fn snapshot_entries(dict: Dict) -> Vec<Value> {
    match Rc::try_unwrap(dict) {
        Ok(entries) => entries
            .into_inner()
            .into_iter()
            .map(|(key, mut value)| {
                value.detach();
                Value::Tuple(vec![key.into_value(), value])
            })
            .collect(),
        Err(dict) => dict
            .borrow()
            .iter()
            .map(|(key, value)| Value::Tuple(vec![value_for_key(key), copy(value)]))
            .collect(),
    }
}

impl Session {
    pub(super) fn iterate(&self, value: Value, s: &Source, span: &Span) -> Outcome<Value> {
        let cursor = match value {
            Value::View(view) => {
                let mut items = s.at(span, view.snapshot())?;
                for value in &mut items {
                    s.at(span, value.check_depth_at(1))?;
                    value.detach();
                }
                NativeIterator::Values(items.into_iter())
            }
            Value::Array(array) => NativeIterator::Values(snapshot_items(array).into_iter()),
            Value::Dict(dict) => NativeIterator::Values(snapshot_entries(dict).into_iter()),
            Value::Tuple(mut items) => {
                items.iter_mut().for_each(Value::detach);
                NativeIterator::Values(items.into_iter())
            }
            Value::Str(text) => NativeIterator::Text(text, 0),
            Value::Iterator(_) => return Ok(value),
            Value::Foreign(object) => return s.at(span, object.iter()).map(Value::Foreign),
            Value::Instance(instance) => {
                let class = instance.borrow().class.clone();
                if class.implements("Iterator") {
                    return Ok(Value::Instance(instance));
                }
                if class.implements("Iterable") {
                    let iter = self.bound(instance, "iter", s, span)?;
                    return self.call(iter, CallArgs::default(), s, span, None);
                }
                return Err(s.error(span, format!("{} is not iterable", class.name)));
            }
            _ => return Err(s.error(span, "value is not iterable")),
        };
        Ok(Value::Iterator(Rc::new(RefCell::new(cursor))))
    }
    pub(super) fn pull(&self, iter: &Value, s: &Source, span: &Span) -> Outcome<Option<Value>> {
        self.heap.safepoint();
        match iter {
            Value::Iterator(iter) => self.advance_cursor(iter, s, span),
            Value::Foreign(object) => s.at(span, object.next()),
            Value::Instance(instance) if instance.borrow().class.implements("Iterator") => {
                let next = self.bound(instance.clone(), "next", s, span)?;
                let result = self.call(next, CallArgs::default(), s, span, None)?;
                let Some(Value::Enum(option)) = self.prelude.get("Option") else {
                    unreachable!("prelude Option")
                };
                if let Value::Tag(name, mut payload, _, Some(owner)) = result
                    && Rc::ptr_eq(&owner, &option)
                {
                    match (name.as_str(), payload.len()) {
                        ("Some", 1) => return Ok(payload.pop()),
                        ("None", 0) => return Ok(None),
                        _ => (),
                    }
                }
                Err(s.error(span, "Iterator.next must return a prelude Option"))
            }
            _ => Err(s.error(span, "Iterable.iter must return an Iterator")),
        }
    }

    pub(super) fn method(
        &self,
        receiver: Value,
        name: &str,
        args: CallArgs,
        site: MethodSite<'_>,
    ) -> Outcome<Value> {
        let MethodSite {
            source: s,
            span,
            first_span,
            ..
        } = site;
        let signature = contract::method(&receiver, name)
            .ok_or_else(|| s.error(span, format!("unknown method `{name}`")))?;
        if matches!(name, "sort" | "as_sorted" | "to_sorted" | "is_sorted") {
            return self.order_array(receiver, name, args, s, span);
        }
        if name == "split"
            && let Value::Str(text) = &receiver
        {
            return s.at(span, text::split(text, args));
        }
        let lookup = name == "get" && matches!(receiver, Value::Dict(_));
        if matches!(
            name,
            "get" | "get_or" | "get_or_insert" | "setdefault" | "update" | "clear"
        ) && !args.named.is_empty()
        {
            let owner = if matches!(receiver, Value::Array(_) | Value::View(_)) {
                "array"
            } else {
                "dict"
            };
            return Err(s.error(
                span,
                format!("{owner}.{name} accepts positional arguments only"),
            ));
        }
        let mut args = s.at(span, args.require_positional())?;
        if lookup && !(1..=2).contains(&args.len()) {
            return Err(s.error(
                span,
                format!(
                    "dict.get expects one or two arguments, found {}",
                    args.len()
                ),
            ));
        }
        if !lookup && signature.len() != args.len() {
            return Err(s.error(
                span,
                format!(
                    "{name} expects {} arguments, found {}",
                    signature.len(),
                    args.len()
                ),
            ));
        }
        if name == "iter" {
            return self.iterate(receiver, s, span);
        }
        if let Value::View(view) = &receiver {
            s.at(span, view.check())?;
            match name {
                "append" | "push" | "extend" | "insert" | "clear" | "pop" | "popOption"
                | "pop_option" | "remove" | "removeOption" | "remove_at" | "remove_at_option" => {
                    return Err(s.error(span, view::FIXED));
                }
                "reverse" => {
                    view.reverse(&self.slots);
                    return Ok(Value::Unit);
                }
                "get_option" => {
                    let key = args.pop().expect("checked arity");
                    let n = s.at(first_span, key.integer_index("index must be an integer"))?;
                    s.at(span, view.check())?;
                    let Some(i) = index(n, view.len()).filter(|&i| i < view.len()) else {
                        return Ok(self.option(None));
                    };
                    let value = s.at(span, view.get(i))?;
                    s.at(span, value.check_depth_at(1))?;
                    return Ok(self.option(Some(copy(&value))));
                }
                "contains" | "index" | "index_of" | "find_index" => {
                    let array = s.at(span, self.view_array(view))?;
                    return self.array_method(array, name, args, s, span, first_span);
                }
                _ => {}
            }
        }
        if name == "clear" {
            match receiver {
                Value::Array(array) => self.clear_collection(&array),
                Value::Dict(dict) => self.clear_collection(&dict),
                _ => unreachable!("linked collection method"),
            }
            return Ok(Value::Unit);
        }
        if name == "join"
            && let Value::Str(separator) = &receiver
        {
            return self.join_text(separator, args.pop().expect("checked arity"), s, first_span);
        }
        if matches!(name, "is_empty" | "isEmpty" | "len") {
            return Self::method_length(&receiver, name, s, span);
        }
        if matches!(
            name,
            "shallow_copy" | "deep_copy" | "as_reversed" | "to_reversed"
        ) {
            return s.at(span, self.copy_collection(&receiver, name));
        }
        match receiver {
            Value::Array(array) => self.array_method(array, name, args, s, span, first_span),
            Value::Dict(dict) => self.dict_method(dict, name, args.into_iter(), site),
            Value::Str(text) if !matches!(name, "add" | "eq" | "lt" | "le" | "gt" | "ge") => {
                let site = if args.len() == 1 { first_span } else { span };
                s.at(site, text::method(&text, name, &args))
            }
            other => self.primitive_method(other, name, args, s, span),
        }
    }

    pub(super) fn method_length(
        receiver: &Value,
        name: &str,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let length = match receiver {
            Value::View(view) => {
                s.at(span, view.check())?;
                view.len()
            }
            Value::Array(array) => array.borrow().len(),
            Value::Dict(dict) => dict.borrow().len(),
            Value::Str(text) if name != "len" => return Ok(Value::Bool(text.is_empty())),
            Value::Str(text) => text.chars().count(),
            _ => return Err(s.error(span, "value has no length")),
        };
        Ok(if name == "len" {
            Value::Int(length as i64)
        } else {
            Value::Bool(length == 0)
        })
    }

    pub(super) fn append_item(
        &self,
        array: &Array,
        item: Value,
        s: &Source,
        site: &Span,
    ) -> Outcome<Value> {
        let value = s.at(
            site,
            stored_item(array, item, |v| self.array_element(array, v)),
        )?;
        self.heap.track(array);
        array.borrow_mut().push(value);
        Ok(Value::Unit)
    }

    fn clear_collection<T: Default>(&self, target: &Rc<RefCell<T>>) {
        // Host destructors may inspect or refill the collection. Invalidate
        // every old slot and release the borrow before dropping its contents.
        self.slots.clear(target);
        let removed = std::mem::take(&mut *target.borrow_mut());
        drop(removed);
    }

    fn array_method(
        &self,
        array: Array,
        name: &str,
        args: Vec<Value>,
        s: &Source,
        span: &Span,
        first_span: &Span,
    ) -> Outcome<Value> {
        let mut args = args.into_iter();
        match name {
            "push" | "append" => {
                let item = args.next().expect("checked arity");
                return self.append_item(&array, item, s, first_span);
            }
            "extend" => {
                self.extend_array(&array, args.next().expect("checked arity"), s, first_span)?;
            }
            "reverse" => {
                if array.borrow().len() > 1 {
                    self.slots.shift(&array, 0);
                    array.borrow_mut().reverse();
                }
            }
            "pop" | "pop_option" | "popOption" => {
                let value = array.borrow_mut().pop();
                if value.is_some() {
                    self.slots.shift(&array, array.borrow().len());
                }
                return Ok(if name != "pop" {
                    self.option(value)
                } else {
                    value.unwrap_or(Value::Unit)
                });
            }
            "get_option" | "remove" | "remove_at" | "remove_at_option" | "removeOption"
            | "insert" => {
                let key = args.next().expect("checked arity");
                let n = s.at(first_span, key.integer_index("index must be an integer"))?;
                let len = array.borrow().len();
                let optional = matches!(name, "get_option" | "remove_at_option" | "removeOption");
                let Some(i) = index(n, len).filter(|&i| i < len || (name == "insert" && i == len))
                else {
                    if optional {
                        return Ok(self.option(None));
                    }
                    return Err(s.error(
                        first_span,
                        format!("array index out of bounds: index {n}, length {len}"),
                    ));
                };
                if name == "get_option" {
                    let items = array.borrow();
                    s.at(span, items[i].check_depth_at(1))?;
                    return Ok(self.option(Some(copy(&items[i]))));
                } else if name == "insert" {
                    let item = args.next().expect("checked arity");
                    let value = s.at(
                        span,
                        stored_item(&array, item, |v| self.array_element(&array, v)),
                    )?;
                    self.heap.track(&array);
                    if i > array.borrow().len() {
                        return Err(s.error(first_span, "array index out of bounds"));
                    }
                    self.slots.shift(&array, i);
                    array.borrow_mut().insert(i, value);
                } else {
                    self.slots.shift(&array, i);
                    let removed = array.borrow_mut().remove(i);
                    return Ok(if optional {
                        self.option(Some(removed))
                    } else {
                        removed
                    });
                }
            }
            "contains" | "index" | "index_of" | "find_index" => {
                // Validate the argument, but compare the original value like
                // `in`. Converting a large integer to float for storage can
                // change its equality, even inside a tuple or array.
                let needle = args.next().expect("checked arity");
                s.at(first_span, self.array_element(&array, needle.clone()))?;
                // Equality can call user code, including mutation of this very
                // collection. Compare a snapshot without a live RefCell guard.
                let items = array.borrow().clone();
                for (index, item) in items.into_iter().enumerate() {
                    if self.equal(&item, &needle, s, span)? {
                        return Ok(match name {
                            "contains" => Value::Bool(true),
                            "find_index" => self.option(Some(Value::Int(index as i64))),
                            _ => Value::Int(index as i64),
                        });
                    }
                }
                return match name {
                    "contains" => Ok(Value::Bool(false)),
                    "find_index" => Ok(self.option(None)),
                    _ => Err(s.error(first_span, "value not found in array")),
                };
            }
            _ => return Err(s.error(span, "unknown array method")),
        }
        Ok(Value::Unit)
    }
    pub(super) fn dict_method(
        &self,
        dict: Dict,
        name: &str,
        mut args: impl Iterator<Item = Value>,
        site: MethodSite<'_>,
    ) -> Outcome<Value> {
        let MethodSite {
            source: s,
            span,
            first_span,
            result_use,
        } = site;
        if matches!(
            name,
            "keys"
                | "to_keys"
                | "values"
                | "as_values"
                | "to_values"
                | "items"
                | "as_items"
                | "to_items"
        ) {
            return s.at(span, self.dict_projection(&dict, name));
        }
        if name == "update" {
            self.update_dict(&dict, args.next().expect("checked arity"), s, first_span)?;
            return Ok(Value::Unit);
        }
        if matches!(name, "get_or_insert" | "setdefault") {
            // A collection can strengthen its contract at a safepoint.
            // Run it before checking either half of a new entry.
            self.heap.track(&dict);
        }
        let key = s.at(
            first_span,
            self.dict_key(
                &dict,
                args.next()
                    .ok_or_else(|| s.error(span, "expected dictionary key"))?,
            ),
        )?;
        match name {
            "contains_key" | "containsKey" => Ok(Value::Bool(dict.borrow().contains_key(&key))),
            "get_or_insert" | "setdefault" => {
                let item = args.next().expect("checked arity");
                let value = s.at(
                    span,
                    stored_item(&dict, item, |mut v| {
                        v.detach();
                        self.dict_element(&dict, v)
                    }),
                )?;
                // Conversion can reenter and insert the key. Check after it
                // completes, and never drop an unused default under a borrow.
                if let Some(stored) = s.at(span, read_entry(&dict, &key, result_use))? {
                    return Ok(stored);
                }
                let result = result_use.entry(&value);
                self.slots.replaced(&dict);
                dict.borrow_mut().insert(key, value);
                Ok(result)
            }
            "get" | "get_or" | "get_option" | "getOption" => {
                // Both arguments have already run. Look up the key now,
                // including any changes made by evaluating the fallback.
                let fallback = if name == "get_or" {
                    let item = args.next().expect("checked arity");
                    Some(s.at(span, self.dict_element(&dict, item))?)
                } else {
                    args.next()
                };
                let optional = matches!(name, "get_option" | "getOption");
                let usage = if optional {
                    call::ResultUse::Value
                } else {
                    result_use
                };
                let value = s.at(span, read_entry(&dict, &key, usage))?;
                if optional {
                    return Ok(self.option(value));
                }
                if let Some(stored) = value {
                    return Ok(stored);
                }
                let mut fallback = fallback.unwrap_or(Value::Unit);
                // U arguments are normally owned. A host caller may share
                // native storage, which must still obey value semantics.
                s.at(span, fallback.check_depth())?;
                fallback.detach();
                Ok(fallback)
            }
            "insert" => {
                let item = args.next().expect("checked arity");
                let value = s.at(
                    span,
                    stored_item(&dict, item, |v| self.dict_element(&dict, v)),
                )?;
                self.heap.track(&dict);
                self.slots.replaced(&dict);
                let old = dict.borrow_mut().insert(key, value);
                drop(old);
                Ok(Value::Unit)
            }
            "remove" | "remove_option" | "removeOption" => {
                let removed = dict
                    .borrow_mut()
                    .shift_remove_full(&key)
                    .map(|(i, k, value)| {
                        self.slots.remove(&dict, &k, i);
                        value
                    });
                Ok(if name != "remove" {
                    self.option(removed)
                } else {
                    removed.unwrap_or(Value::Unit)
                })
            }
            _ => Err(s.error(span, "unknown dictionary method")),
        }
    }
}

mod batch;
mod copies;
mod text;
pub(super) use text::method as string_method;
mod update;

pub(super) use batch::ArrayBatch;
