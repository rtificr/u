//! Pull-based iterator adapters shared by loops, callbacks and comprehensions.
use super::*;

mod streams;

fn positional(
    name: &str,
    args: CallArgs,
    s: &Source,
    span: &Span,
) -> Outcome<std::vec::IntoIter<Value>> {
    if let Some(key) = args.named.keys().next() {
        return Err(s.error(
            span,
            format!("{name} accepts positional arguments only, got `{key}`"),
        ));
    }
    Ok(args.positional.into_iter())
}

impl NativeIterator {
    /// Move only exact native scalars. Widening, detachment and every other
    /// potentially effectful operation belong to the ordinary pull path.
    fn scalar_prefix(&mut self, limit: usize, ty: &Type, out: &mut Vec<Value>) -> usize {
        match self {
            Self::Values(rows) => {
                let count = rows
                    .as_slice()
                    .iter()
                    .take(limit)
                    .take_while(|value| {
                        (ops::Scalar::from_value(value).is_some() || matches!(value, Value::Str(_)))
                            && contract::unchanged(ty, value)
                    })
                    .count();
                out.extend(rows.take(count));
                count
            }
            Self::Range(range) if contract::unchanged(ty, &Value::Int(0)) => {
                let count = limit.min(range.size_hint().0);
                out.extend(range.take(count).map(Value::Int));
                count
            }
            _ => 0,
        }
    }
}

impl Session {
    /// Fill up to one batch without crossing a safepoint. No borrowed cursor
    /// survives a miss: the very next pull may run a finalizer through an alias.
    fn fill_scalar_prefix(&self, source: &Value, width: usize, out: &mut Vec<Value>) -> bool {
        let Value::Iterator(source) = source else {
            return false;
        };
        let remaining = width - out.len();
        self.heap
            .try_pure_pulls(|ticks| {
                let mut cursor = source.try_borrow_mut().ok()?;
                let used = if let NativeIterator::Checked(view) = &mut *cursor {
                    if ticks < 2 {
                        return None;
                    }
                    let CheckedSource::Function(stream) = &view.source else {
                        return None;
                    };
                    let (Value::Iterator(delegate), depth) = stream.open_delegate()? else {
                        return None;
                    };
                    // The checked cursor enters, resumes the delegate step and
                    // narrows the yield. It charges one pull on each cursor.
                    let _depth = self.reserve_depth(1 + depth + 2).ok()?;
                    let mut delegate = delegate.try_borrow_mut().ok()?;
                    2 * delegate.scalar_prefix(remaining.min(ticks / 2), &view.element.ty, out)
                } else {
                    cursor.scalar_prefix(remaining.min(ticks), &Type::Any, out)
                };
                Some((out.len() == width, used))
            })
            .unwrap_or(false)
    }

    fn strict_option(
        &self,
        name: &str,
        options: &mut IndexMap<String, Value>,
    ) -> Result<bool, String> {
        let flag = options.shift_remove("strict");
        if let Some(label) = options.keys().next() {
            return Err(format!("{name} received unknown named argument `{label}`"));
        }
        match flag {
            None => Ok(false),
            Some(value) => match self.coerce(&Type::Bool, value)? {
                Value::Bool(strict) => Ok(strict),
                _ => unreachable!("coerced boolean"),
            },
        }
    }

    fn batched(&self, mut args: CallArgs, s: &Source, span: &Span) -> Outcome<NativeIterator> {
        if args.positional.len() > 2 {
            return Err(s.error(span, "batched accepts only items and n positionally"));
        }
        let mut positional = args.positional.into_iter();
        let mut required = |name: &str| match (positional.next(), args.named.shift_remove(name)) {
            (Some(value), None) | (None, Some(value)) => Ok(value),
            (Some(_), Some(_)) => Err(s.error(span, format!("duplicate argument `{name}`"))),
            (None, None) => Err(s.error(span, format!("batched requires `{name}`"))),
        };
        let items = required("items")?;
        let width = required("n")?;
        let strict = s.at(span, self.strict_option("batched", &mut args.named))?;
        let width = s.at(span, width.integer_index("batched n must be an int"))?;
        let n = usize::try_from(width)
            .ok()
            .and_then(std::num::NonZeroUsize::new)
            .ok_or_else(|| s.error(span, "batched n must be a positive collection size"))?;
        // Validate all options before opening a potentially effectful source.
        s.at(span, items.check_depth())?;
        Ok(NativeIterator::Batched {
            source: Box::new(self.iterate(items, s, span)?),
            n,
            strict,
        })
    }

    pub(super) fn iterator_call(
        &self,
        kind: Builtin,
        mut args: CallArgs,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let cursor = match kind {
            Builtin::Iter => {
                let mut items = positional("iter", args, s, span)?;
                match items.len() {
                    1 => {
                        let it = self.iterate(items.next().unwrap(), s, span)?;
                        // Wrap host cursors to expose U's Option-valued next().
                        return s.at(span, self.coerce(&Type::Iterator(Box::new(Type::Any)), it));
                    }
                    2 => {
                        let function = items.next().unwrap();
                        let sentinel = items.next().unwrap();
                        self.until(function, sentinel, s, span)?
                    }
                    _ => {
                        return Err(
                            s.error(span, "iter expects an iterable or a supplier and sentinel")
                        );
                    }
                }
            }
            Builtin::Map => self.map_cursor(args, s, span)?,
            Builtin::Filter => self.filter_cursor(args, s, span)?,
            Builtin::Batched => self.batched(args, s, span)?,
            Builtin::Zip => {
                let strict = s.at(span, self.strict_option("zip", &mut args.named))?;
                let mut items = args.positional.into_iter();
                let open = |item: Value| {
                    // Embedded callers can provide native containers directly.
                    s.at(span, item.check_depth())?;
                    self.iterate(item, s, span)
                };
                if items.len() == 2 && !strict {
                    let left = open(items.next().unwrap())?;
                    let right = open(items.next().unwrap())?;
                    NativeIterator::Zip(Box::new((left, right)))
                } else {
                    let sources = items.map(open).collect::<Outcome<Box<[_]>>>()?;
                    NativeIterator::ZipMany { sources, strict }
                }
            }
            Builtin::Enumerate => {
                let index = args.named.shift_remove("start");
                if let Some(key) = args.named.keys().next() {
                    return Err(s.error(
                        span,
                        format!("enumerate received unknown named argument `{key}`"),
                    ));
                }
                let mut items = args.positional.into_iter();
                if !(1..=2).contains(&items.len()) {
                    return Err(s.error(
                        span,
                        "enumerate expects an iterable and optional starting index",
                    ));
                }
                let source = items.next().unwrap();
                let start = match (items.next(), index) {
                    (None, None) => 0,
                    (Some(_), Some(_)) => return Err(s.error(span, "duplicate argument `start`")),
                    (Some(value), None) | (None, Some(value)) => {
                        s.at(span, value.integer_index("enumerate start must be an int"))?
                    }
                };
                NativeIterator::Enumerate(Box::new(self.iterate(source, s, span)?), Some(start))
            }
            _ => unreachable!("iterator intrinsic"),
        };
        let cursor = Rc::new(RefCell::new(cursor));
        self.heap.track(&cursor);
        Ok(Value::Iterator(cursor))
    }

    // A host iterator can reuse mutable native storage across pulls. Take
    // each value before the next pull, preserving object and ref identity.
    pub(super) fn detached_item(
        &self,
        cursor: &Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Option<Value>> {
        self.pull_for(cursor, Passing::Handle, s, span)
    }

    fn pull_for(
        &self,
        cursor: &Value,
        passing: Passing,
        s: &Source,
        span: &Span,
    ) -> Outcome<Option<Value>> {
        self.pull(cursor, s, span)?
            .map(|item| passing.capture(self, item, s, span))
            .transpose()
    }

    pub(super) fn detached_value(mut item: Value, s: &Source, span: &Span) -> Outcome<Value> {
        if item.has_value_children() {
            s.at(span, item.check_depth())?;
            item.detach();
        }
        Ok(item)
    }

    fn parallel_row(
        &self,
        name: &str,
        passing: Passing,
        sources: &[Value],
        strict: bool,
        s: &Source,
        span: &Span,
    ) -> Outcome<Option<Vec<Value>>> {
        let Some((first, rest)) = sources.split_first() else {
            return Ok(None);
        };
        let mismatch = |position: usize, relation: &str| {
            let before = if position == 2 {
                "argument 1".to_owned()
            } else {
                format!("arguments 1-{}", position - 1)
            };
            s.error(
                span,
                format!("{name}() argument {position} is {relation} than {before}"),
            )
        };
        let Some(head) = self.pull_for(first, passing, s, span)? else {
            // Only strict adapters probe later inputs after the first one
            // stops. The first extra item proves a mismatch. Leave every
            // cursor beyond it untouched, including on a failed pull.
            if strict {
                for (index, source) in rest.iter().enumerate() {
                    if self.pull(source, s, span)?.is_some() {
                        return Err(mismatch(index + 2, "longer"));
                    }
                }
            }
            return Ok(None);
        };
        let mut row = Vec::with_capacity(sources.len());
        row.push(head);
        for (index, source) in rest.iter().enumerate() {
            let Some(item) = self.pull_for(source, passing, s, span)? else {
                if strict {
                    return Err(mismatch(index + 2, "shorter"));
                }
                return Ok(None);
            };
            row.push(item);
        }
        Ok(Some(row))
    }

    /// A sequence of typed projections shares a single live cursor. Keep
    /// each view suspended during its pull and check, including across host
    /// reentry. Walk the views iteratively so a round trip through a host
    /// never consumes the evaluation stack just to reach the actual source.
    fn pull_views(&self, input: &mut Value, s: &Source, span: &Span) -> Outcome<Option<Value>> {
        use CheckedSource::{Exhausted, Pulling, Ready};
        let mut layers = Vec::new();
        let mut outcome = loop {
            let Value::Iterator(source) = input else {
                break self.pull(input, s, span);
            };
            // Same safepoint as pull(), before accessing this cursor. A
            // finalizer may advance an alias, so inspect its state afterwards.
            self.heap.safepoint();
            let mut cursor = source.borrow_mut();
            let NativeIterator::Checked(view) = &mut *cursor else {
                drop(cursor);
                break self.advance_cursor(source, s, span);
            };
            if !matches!(view.source, Ready(_)) {
                // A suspended function has its own resume and close policy.
                drop(cursor);
                break self.advance_cursor(source, s, span);
            }
            let Ready(next) = std::mem::replace(&mut view.source, Pulling) else {
                unreachable!()
            };
            let element = view.element.clone();
            drop(cursor);
            layers.push((std::mem::replace(input, next), element));
        };
        for (parent, element) in layers.into_iter().rev() {
            if let Ok(Some(item)) = outcome {
                outcome = s.at(span, self.narrow(Some(&element), item)).map(Some);
            }
            // A bad item is consumed, and every affected view remains
            // available for a retry. Only clean exhaustion closes a view.
            let child = std::mem::replace(input, parent);
            let Value::Iterator(source) = input else {
                unreachable!()
            };
            if let NativeIterator::Checked(view) = &mut *source.borrow_mut() {
                view.source = if matches!(outcome, Ok(None)) {
                    Exhausted
                } else {
                    Ready(child)
                };
            }
        }
        outcome
    }

    pub(super) fn advance_cursor(
        &self,
        iter: &RefCell<NativeIterator>,
        s: &Source,
        span: &Span,
    ) -> Outcome<Option<Value>> {
        use NativeIterator::*;
        // A user-defined next() is allowed to call back into U. Never hold
        // a RefCell borrow over that call, even through a nested adapter.
        let mut adapter = {
            let mut cursor = iter.borrow_mut();
            if matches!(&*cursor, Map { .. } | Filter(_))
                && let Some(value) = self.native_callback_item(&cursor, &self.heap.scalar_pass())
            {
                return Ok(Some(value));
            }
            match &mut *cursor {
                Advancing => return Err(s.error(span, "iterator is already advancing")),
                Checked(view) => {
                    use CheckedSource::{Exhausted, Function, Pulling, Ready};
                    let mut source = match std::mem::replace(&mut view.source, Pulling) {
                        state @ (Ready(_) | Function(_)) => state,
                        Pulling => return Err(s.error(span, "iterator is already advancing")),
                        Exhausted => {
                            view.source = Exhausted;
                            return Ok(None);
                        }
                    };
                    let element = Rc::clone(&view.element);
                    drop(cursor);
                    let outcome = (|| {
                        let _depth = self.enter(s, span)?;
                        match &mut source {
                            Ready(input) => self
                                .pull_views(input, s, span)?
                                .map(|item| s.at(span, self.narrow(Some(&element), item)))
                                .transpose(),
                            Function(stream) => stream.resume(self, &element, s, span),
                            _ => unreachable!("only active iterators pull"),
                        }
                    })();
                    // A checked view can retry a failed pull. Generator
                    // functions close on error. Drop the detached state
                    // only after releasing the borrow, including at EOF.
                    let close = matches!(outcome, Ok(None))
                        || (outcome.is_err() && matches!(source, Function(_)));
                    if let Checked(view) = &mut *iter.borrow_mut() {
                        view.source = if close { Exhausted } else { source };
                    }
                    return outcome;
                }
                Generator(_)
                | Map { .. }
                | Filter(_)
                | Until(_)
                | Zip(_)
                | ZipMany { .. }
                | Enumerate(..)
                | Batched { .. } => std::mem::replace(&mut *cursor, Advancing),
                _ => return Ok(cursor.advance()),
            }
        };
        let mut exhausted = false;
        let outcome = (|| {
            let _depth = self.enter(s, span)?;
            match &mut adapter {
                Generator(stream) => self.next_generated(stream),
                Zip(pair) => {
                    let Some(a) = self.detached_item(&pair.0, s, span)? else {
                        return Ok(None);
                    };
                    let Some(b) = self.detached_item(&pair.1, s, span)? else {
                        return Ok(None);
                    };
                    let row = Value::Tuple(vec![a, b]);
                    s.at(span, row.check_depth())?;
                    Ok(Some(row))
                }
                ZipMany { sources, strict } => {
                    let Some(row) =
                        self.parallel_row("zip", Passing::Handle, sources, *strict, s, span)?
                    else {
                        return Ok(None);
                    };
                    let row = Value::Tuple(row);
                    s.at(span, row.check_depth())?;
                    Ok(Some(row))
                }
                Map {
                    function,
                    sources,
                    strict,
                } => self.mapped(function, sources, *strict, s, span),
                Filter(pair) => self.selected(&pair.0, &pair.1, s, span),
                Until(pair) => self.until_item(&pair.0, &pair.1, s, span),
                Batched { source, n, strict } => {
                    // A very large n can still describe a tiny input. Grow
                    // only with actual items, and never probe past a full row.
                    let mut items = Vec::new();
                    while items.len() < n.get() {
                        if n.get() - items.len() > 1
                            && self.fill_scalar_prefix(source, n.get(), &mut items)
                        {
                            break;
                        }
                        let Some(item) = self.detached_item(source, s, span)? else {
                            exhausted = true;
                            if items.is_empty() {
                                return Ok(None);
                            }
                            if *strict {
                                return Err(s.error(span, "batched(): incomplete batch"));
                            }
                            break;
                        };
                        items.push(item);
                    }
                    let batch = Value::Array(Rc::new(RefCell::new(items)));
                    s.at(span, batch.check_depth())?;
                    Ok(Some(batch))
                }
                Enumerate(source, index) => {
                    let Some(value) = self.pull(source, s, span)? else {
                        return Ok(None);
                    };
                    let i = index.ok_or_else(|| s.error(span, "enumerate index overflow"))?;
                    *index = i.checked_add(1);
                    Ok(Some(Value::Tuple(vec![Value::Int(i), value])))
                }
                _ => unreachable!("iterator adapter"),
            }
        })();
        // A short batch observes exhaustion even when it yields a row.
        // Failed batches and generators discard incomplete work. Strict
        // zip and the callback adapters can retry from their live positions.
        let close =
            exhausted || matches!(adapter, Generator(_) | Batched { .. }) && outcome.is_err();
        if close || matches!(outcome, Ok(None)) {
            *iter.borrow_mut() = Range(0..0);
        } else {
            *iter.borrow_mut() = adapter;
        }
        outcome
    }
}
