//! Cursor consumers. Pull through the ordinary iteration protocol, including
//! when a generator, host iterator or implementation reenters U.
use super::*;
use ops::{Scalar, ScalarOp};

fn numeric(value: &Value) -> bool {
    matches!(value, Value::Int(_) | Value::Float(_) | Value::Foreign(_))
}

impl NativeIterator {
    /// Inspect a row without advancing. Only adapters that can commit a
    /// successful probe with a single infallible advance are eligible.
    #[inline]
    pub(super) fn peek_row<T>(&self, project: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        let head = match self {
            Self::Range(range) => &Value::Int(range.clone().next()?),
            Self::Stepped { next, end, step } => {
                &Value::Int(Self::stepped_head(*next, *end, *step)?)
            }
            Self::Values(items) => items.as_slice().first()?,
            Self::BackValues(items) => items.as_slice().last()?,
            _ => return None,
        };
        project(head)
    }
}

impl Session {
    pub(super) fn gather(&self, source: Value, s: &Source, span: &Span) -> Outcome<Vec<Value>> {
        if let Value::Array(array) = source {
            return Ok(snapshot_items(array));
        }
        let iter = self.iterate(source, s, span)?;
        let mut items = Vec::new();
        while let Some(item) = self.pull(&iter, s, span)? {
            items.push(item);
        }
        Ok(items)
    }

    pub(super) fn aggregate(
        &self,
        kind: Builtin,
        mut args: CallArgs,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        if matches!(kind, Builtin::Min | Builtin::Max) {
            return self.extremum(kind, args, s, span);
        }
        let start = if kind == Builtin::Sum {
            args.named.shift_remove("start")
        } else {
            None
        };
        let mut values = s.at(span, args.require_positional())?.into_iter();
        let name = match kind {
            Builtin::Collect => "collect",
            Builtin::Sum => "sum",
            Builtin::Any => "any_of",
            Builtin::All => "all_of",
            _ => unreachable!("iterator consumer"),
        };
        if kind == Builtin::Sum {
            if !(1..=2).contains(&values.len()) {
                return Err(s.error(span, "sum expects an iterable and optional start"));
            }
        } else if values.len() != 1 {
            return Err(s.error(span, format!("{name} expects one iterable")));
        }
        let source = values.next().expect("checked arity");
        let total = match (values.next(), start) {
            (Some(_), Some(_)) => return Err(s.error(span, "duplicate argument `start`")),
            (Some(value), _) | (_, Some(value)) => value,
            _ => Value::Int(0),
        };
        if !numeric(&total) {
            return Err(s.error(span, "sum start must be numeric"));
        }
        if kind == Builtin::Collect {
            let items = self.gather(source, s, span)?;
            return Ok(Value::Array(Rc::new(RefCell::new(items))));
        }
        let iter = self.iterate(source, s, span)?;
        match kind {
            Builtin::Sum => self.sum(&iter, total, s, span),
            Builtin::Any | Builtin::All => {
                let stop = kind == Builtin::Any;
                while let Some(item) = self.reduce_scalars(
                    &iter,
                    s,
                    span,
                    |v| matches!(v, Scalar::Bool(flag) if flag != stop),
                )? {
                    let flag = match item {
                        Value::Bool(flag) => flag,
                        Value::Foreign(host) => s.at(span, host.truthy())?,
                        _ => return Err(s.error(span, format!("{name} condition must be bool"))),
                    };
                    if flag == stop {
                        return Ok(Value::Bool(stop));
                    }
                }
                Ok(Value::Bool(!stop))
            }
            _ => unreachable!("iterator consumer"),
        }
    }

    fn projected_scalar(
        &self,
        stream: &GeneratorIterator,
        pass: &collect::ScalarPass<'_>,
    ) -> Option<Scalar> {
        let plan = stream.projection.as_deref()?;
        let [(_, Value::Iterator(source))] = stream.levels.as_slice() else {
            return None;
        };
        let mut cursor = source.try_borrow_mut().ok()?;
        let (left, right) = match &*cursor {
            NativeIterator::Zip(pair) => (&pair.0, &pair.1),
            NativeIterator::ZipMany { sources, .. } => {
                let [a, b] = sources.as_ref() else {
                    return None;
                };
                (a, b)
            }
            _ => {
                return self.pure_scalar_item(pass, &mut cursor, |item| {
                    plan.scalar(self, std::slice::from_ref(item))
                });
            }
        };
        self.pure_scalar_pair(pass, left, right, true, |pair| plan.scalar(self, pair))
    }

    /// Zip and two-input map consume their sources in order. Only commit
    /// complete, primitive rows. Ordinary pulls handle aliases, exhaustion,
    /// strict mismatches, checked inputs and any operation that can reenter.
    pub(super) fn pure_scalar_pair(
        &self,
        pass: &collect::ScalarPass<'_>,
        left: &Value,
        right: &Value,
        zipped: bool,
        project: impl Fn(&[Value; 2]) -> Option<Option<Scalar>>,
    ) -> Option<Scalar> {
        let _depth = self.reserve_depth(1).ok()?;
        // The caller already charged the outer generator or map. A zip
        // occupies an extra level only while fetching its inputs.
        let cost = if zipped {
            let _zip = self.reserve_depth(1).ok()?;
            3
        } else {
            2
        };
        let (Value::Iterator(a), Value::Iterator(b)) = (left, right) else {
            return None;
        };
        let mut a = a.try_borrow_mut().ok()?;
        let mut b = b.try_borrow_mut().ok()?; // Shared cursor needs two sequential pulls.
        loop {
            let next = pass.probe(cost, || {
                let x = a.peek_row(Scalar::from_value)?;
                let y = b.peek_row(Scalar::from_value)?;
                project(&[x.value(), y.value()])
            })?;
            a.advance();
            b.advance();
            if let Some(value) = next {
                return Some(value);
            }
        }
    }

    /// Peek only while a native cursor cannot run a finalizer. A pure plan
    /// returns None to leave this row and its safepoint for an ordinary
    /// pull, Some(None) to skip a row, or Some(Some(value)) to emit one.
    pub(super) fn pure_scalar_item(
        &self,
        pass: &collect::ScalarPass<'_>,
        source: &mut NativeIterator,
        project: impl Fn(&Value) -> Option<Option<Scalar>>,
    ) -> Option<Scalar> {
        let _depth = self.reserve_depth(1).ok()?;
        loop {
            let next = pass.probe(1, || source.peek_row(&project))?;
            // A successful guard proved the entire input is primitive,
            // including ignored fields. Its release cannot call a finalizer.
            source.advance();
            if let Some(value) = next {
                return Some(value);
            }
        }
    }

    /// Consume a prefix without returning a full Outcome<Value> per item.
    /// On the first miss, return that already-pulled value for ordinary
    /// dispatch. The consumer handles *only* side-effect-free scalar ops.
    fn reduce_scalars(
        &self,
        iter: &Value,
        s: &Source,
        span: &Span,
        mut consume: impl FnMut(Scalar) -> bool,
    ) -> Outcome<Option<Value>> {
        let mut pass = self.heap.scalar_pass();
        loop {
            let next = if let Value::Iterator(cursor) = iter {
                // Before every pull, even exhaustion, a finalizer can move
                // an alias. Never borrow the cursor across such a callback.
                pass.poll();
                let mut current = cursor.borrow_mut();
                match &mut *current {
                    NativeIterator::Range(_) | NativeIterator::Stepped { .. } => {
                        let Some(i) = current.advance_range() else {
                            return Ok(None);
                        };
                        if consume(Scalar::Int(i)) {
                            continue;
                        }
                        return Ok(Some(Value::Int(i)));
                    }
                    NativeIterator::Generator(stream)
                        if let Some(n) = self.projected_scalar(stream, &pass) =>
                    {
                        if consume(n) {
                            continue;
                        }
                        return Ok(Some(n.value()));
                    }
                    NativeIterator::Values(rows) => rows.next(),
                    NativeIterator::BackValues(rows) => rows.next_back(),
                    row @ (NativeIterator::Map { .. } | NativeIterator::Filter(_))
                        if let Some(value) = self.native_callback_item(row, &pass) =>
                    {
                        Some(value)
                    }
                    _ => {
                        // A general pull may release an owner, mutate a
                        // collection, allocate a cycle or call user code.
                        pass = self.heap.scalar_pass();
                        drop(current);
                        self.advance_cursor(cursor, s, span)?
                    }
                }
            } else {
                self.pull(iter, s, span)?
            };
            if !next
                .as_ref()
                .and_then(Scalar::from_value)
                .is_some_and(&mut consume)
            {
                return Ok(next);
            }
        }
    }

    fn sum(&self, iter: &Value, mut total: Value, s: &Source, span: &Span) -> Outcome<Value> {
        // Preserve left-to-right overflow and promotion, even if the
        // accumulator becomes a host object halfway through the stream.
        if let Some(mut acc) = Scalar::from_value(&total) {
            let add = ScalarOp::new(BinaryOp::Add);
            let missed = self.reduce_scalars(iter, s, span, |n| {
                if let Some(next) = add.apply(acc, n) {
                    acc = next;
                    true
                } else {
                    false
                }
            })?;
            let Some(item) = missed else {
                return Ok(acc.value());
            };
            total = self.sum_item(acc.value(), item, s, span)?;
        }
        while let Some(item) = self.pull(iter, s, span)? {
            total = self.sum_item(total, item, s, span)?;
        }
        Ok(total)
    }

    fn sum_item(&self, total: Value, item: Value, s: &Source, span: &Span) -> Outcome<Value> {
        if !numeric(&item) {
            return Err(s.error(span, "sum expects numeric elements"));
        }
        let total = self.binary(total, BinaryOp::Add, item, s, span)?;
        if !numeric(&total) {
            return Err(s.error(span, "sum addition must produce a numeric value"));
        }
        Ok(total)
    }
}

#[cfg(test)]
mod pair_tests;
