//! Lazy callback adapters. Open all sources once, then run callbacks only
//! on demand. State lives in the same traced cursors as zip and batched.
use super::*;

fn callback(function: &Value, width: usize, name: &str, s: &Source, span: &Span) -> Outcome<()> {
    if !function.is_callable() {
        return Err(s.error(span, format!("{name} expects a callable")));
    }
    if !function.accepts_positional(width) {
        return Err(s.error(
            span,
            format!("{name} callback cannot accept {width} positional arguments"),
        ));
    }
    Ok(())
}

impl Session {
    pub(crate) fn next_item(&self, args: CallArgs, s: &Source, span: &Span) -> Outcome<Value> {
        let mut args = positional("next", args, s, span)?;
        if !(1..=2).contains(&args.len()) {
            return Err(s.error(span, "next expects an iterator and optional fallback"));
        }
        let cursor = args.next().unwrap();
        // No implicit iter() here, even for a host cursor whose __iter__
        // has side effects or is absent entirely.
        if !matches!(&cursor, Value::Iterator(_))
            && !cursor.implements_interface("Iterator")
            && !matches!(&cursor, Value::Foreign(host) if host.is_iterator())
        {
            return Err(s.error(span, "next expects an iterator"));
        }
        // The pull may overwrite a host's reusable native row buffer.
        // Snapshot the already evaluated fallback before invoking it.
        let fallback = args
            .next()
            .map(|v| Self::detached_value(v, s, span))
            .transpose()?;
        self.detached_item(&cursor, s, span)?
            .or(fallback)
            .ok_or_else(|| s.error(span, "next: iterator is exhausted"))
    }

    pub(super) fn map_cursor(
        &self,
        mut args: CallArgs,
        s: &Source,
        span: &Span,
    ) -> Outcome<NativeIterator> {
        let strict = s.at(span, self.strict_option("map", &mut args.named))?;
        let mut inputs = args.positional.into_iter();
        if inputs.len() < 2 {
            return Err(s.error(span, "map expects a callable and at least one iterable"));
        }
        let function = inputs.next().unwrap();
        callback(&function, inputs.len(), "map", s, span)?;
        let sources = inputs
            .map(|input| {
                s.at(span, input.check_depth())?;
                self.iterate(input, s, span)
            })
            .collect::<Outcome<Box<[_]>>>()?;
        Ok(NativeIterator::Map {
            function: Box::new(function),
            sources,
            strict,
        })
    }

    pub(super) fn filter_cursor(
        &self,
        args: CallArgs,
        s: &Source,
        span: &Span,
    ) -> Outcome<NativeIterator> {
        let mut inputs = positional("filter", args, s, span)?;
        if inputs.len() != 2 {
            return Err(s.error(span, "filter expects a predicate and an iterable"));
        }
        let predicate = inputs.next().unwrap();
        if !matches!(predicate, Value::Unit) {
            callback(&predicate, 1, "filter", s, span)?;
        }
        let input = inputs.next().unwrap();
        s.at(span, input.check_depth())?;
        let cursor = self.iterate(input, s, span)?;
        Ok(NativeIterator::Filter(Box::new((predicate, cursor))))
    }

    /// Native adapters can use the same guarded pull as generator
    /// expressions. The first ordinary call prepares the callback plan.
    /// Filter returns the original row even when the parameter widened.
    pub(crate) fn native_callback_item(
        &self,
        adapter: &NativeIterator,
        pass: &collect::ScalarPass<'_>,
    ) -> Option<Value> {
        let (function, source, filter) = match adapter {
            NativeIterator::Map {
                function, sources, ..
            } => {
                if let [left, right] = sources.as_ref() {
                    return self
                        .pure_scalar_pair(pass, left, right, false, |pair| {
                            self.scalar_callback(function, pair).map(Some)
                        })
                        .map(ops::Scalar::value);
                }
                let [source] = sources.as_ref() else {
                    return None;
                };
                (function.as_ref(), source, false)
            }
            NativeIterator::Filter(pair) => (&pair.0, &pair.1, true),
            _ => return None,
        };
        let Value::Iterator(source) = source else {
            return None;
        };
        let mut cursor = source.try_borrow_mut().ok()?;
        if !filter && let NativeIterator::Filter(pair) = &*cursor {
            return self.mapped_filter(function, pair, pass);
        }
        self.pure_scalar_item(pass, &mut cursor, |row| {
            let output = self.scalar_callback(function, std::slice::from_ref(row))?;
            if filter {
                let keep = output.value().truthy().ok()?;
                Some(keep.then_some(ops::Scalar::from_value(row)?))
            } else {
                Some(Some(output))
            }
        })
        .map(ops::Scalar::value)
    }

    /// Keep the source row in place until both pure calls have succeeded.
    /// A predicate or transform miss leaves that row for normal dispatch.
    fn mapped_filter(
        &self,
        function: &Value,
        (predicate, input): &(Value, Value),
        pass: &collect::ScalarPass<'_>,
    ) -> Option<Value> {
        let Value::Iterator(input) = input else {
            return None;
        };
        let _map = self.reserve_depth(1).ok()?;
        let mut cursor = input.try_borrow_mut().ok()?;
        loop {
            let output = pass.filtered(|| {
                cursor.peek_row(|row| {
                    let args = std::slice::from_ref(row);
                    let keep = {
                        let _filter = self.reserve_depth(1).ok()?;
                        let value = if matches!(predicate, Value::Unit) {
                            ops::Scalar::from_value(row)?
                        } else {
                            self.scalar_callback(predicate, args)?
                        };
                        value.value().truthy().ok()?
                    };
                    if !keep {
                        return Some(None);
                    }
                    self.scalar_callback(function, args).map(Some)
                })
            })?;
            cursor.advance();
            if let Some(value) = output {
                return Some(value.value());
            }
        }
    }

    pub(super) fn mapped(
        &self,
        function: &Value,
        sources: &[Value],
        strict: bool,
        s: &Source,
        span: &Span,
    ) -> Outcome<Option<Value>> {
        let passing = Passing::for_call(function);
        let row = if let [source] = sources {
            let Some(item) = self.pull_for(source, passing, s, span)? else {
                return Ok(None);
            };
            if let Some(output) = self.scalar_callback(function, std::slice::from_ref(&item)) {
                return Ok(Some(output.value()));
            }
            vec![item]
        } else {
            // Complete the entire row (or report a length mismatch) before
            // accessing any capture. Pulling a later input can change it.
            let Some(row) = self.parallel_row("map", passing, sources, strict, s, span)? else {
                return Ok(None);
            };
            if let Some(output) = self.scalar_callback(function, &row) {
                return Ok(Some(output.value()));
            }
            row
        };
        let result = self.call_for(
            function.clone(),
            CallArgs::positional(row),
            s,
            span,
            None,
            call::ResultUse::Value,
        )?;
        Self::detached_value(result, s, span).map(Some)
    }

    pub(super) fn selected(
        &self,
        predicate: &Value,
        source: &Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Option<Value>> {
        while let Some(row) = self.detached_item(source, s, span)? {
            let keep = if matches!(predicate, Value::Unit) {
                s.at(span, convert::boolean(&row))?
            } else if let Some(result) = self.scalar_callback(predicate, std::slice::from_ref(&row))
            {
                s.at(span, convert::boolean(&result.value()))?
            } else {
                // A predicate receiving a native container by value cannot
                // modify the row that filter will forward to its consumer.
                let result = self.call(
                    predicate.clone(),
                    CallArgs::positional([row.clone()]),
                    s,
                    span,
                    None,
                )?;
                s.at(span, convert::boolean(&result))?
            };
            if keep {
                return Ok(Some(row));
            }
        }
        Ok(None)
    }

    pub(super) fn until(
        &self,
        function: Value,
        sentinel: Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<NativeIterator> {
        callback(&function, 0, "iter", s, span)?;
        let sentinel = Self::detached_value(sentinel, s, span)?;
        Ok(NativeIterator::Until(Box::new((function, sentinel))))
    }

    pub(super) fn until_item(
        &self,
        function: &Value,
        sentinel: &Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Option<Value>> {
        let Some(item) = self.supply(function, s, span)? else {
            return Ok(None);
        };
        let item = Self::detached_value(item, s, span)?;
        // Like CPython's callable iterator, identity wins even if the
        // object's equality operator would raise or yield a tensor.
        let identical = match (sentinel, &item) {
            (Value::Instance(a), Value::Instance(b)) => Rc::ptr_eq(a, b),
            (Value::Iterator(a), Value::Iterator(b)) => Rc::ptr_eq(a, b),
            (Value::Foreign(a), Value::Foreign(b)) => Rc::ptr_eq(a, b) || a.identical(b.as_ref()),
            _ => false,
        };
        if identical || self.equal(sentinel, &item, s, span)? {
            Ok(None)
        } else {
            Ok(Some(item))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_filters_only_charge_consumed_rows_and_leave_guard_misses_in_place() {
        let mut vm = Interpreter::default();
        let text = "let rows = filter(|n: int| n % 3 == 0, range(10)); assert(next(rows)==0); rows";
        let program = u_syntax::parse("filtered.u", text).unwrap();
        let Value::Iterator(rows) = vm.run(&program, "filtered.u", text).unwrap() else {
            panic!("expected iterator")
        };
        let session = &vm.session;
        let left = session.heap.quiet_ticks();
        let advance = || session.native_callback_item(&rows.borrow(), &session.heap.scalar_pass());
        assert!(matches!(advance(), Some(Value::Int(3))));
        assert_eq!(session.heap.quiet_ticks(), left - 3);
        // Only 4 and 5 can be rejected before the pending collection.
        while session.heap.quiet_ticks() > 2 {
            session.heap.safepoint();
        }
        assert!(advance().is_none());
        assert_eq!(session.heap.quiet_ticks(), 0);
        session.heap.safepoint();
        let left = session.heap.quiet_ticks();
        {
            let _deep = session.reserve_depth(NESTING_LIMIT - 3).unwrap();
            assert!(advance().is_none());
            assert_eq!(session.heap.quiet_ticks(), left);
        }
        assert!(matches!(advance(), Some(Value::Int(6))));
        assert_eq!(session.heap.quiet_ticks(), left - 1);
    }

    #[test]
    fn a_nested_filter_reserves_its_own_pull_through_skips_and_failures() {
        let text = r#"
let input = range(10)
let triples = filter(|n: int| n % 3 == 0, input)
let rows = map(|n: int| 12 / (6 - n), triples)
assert(next(rows) == 2)
rows
"#;
        let mut vm = Interpreter::default();
        let program = u_syntax::parse("filtered.u", text).unwrap();
        let iter = vm.run(&program, "filtered.u", text).unwrap();
        let Value::Iterator(rows) = &iter else {
            panic!()
        };
        let session = &vm.session;
        let Value::Iterator(source) = session.env.get("input").unwrap() else {
            panic!()
        };
        let advance = || session.native_callback_item(&rows.borrow(), &session.heap.scalar_pass());
        let head = || source.borrow().peek_row(ops::Scalar::from_value).unwrap();
        while session.heap.quiet_ticks() > 3 {
            session.heap.safepoint();
        }
        {
            let _deep = session.reserve_depth(NESTING_LIMIT - 4).unwrap();
            assert!(advance().is_none());
            assert!(matches!(head(), ops::Scalar::Int(1)));
        }
        assert!(advance().is_none());
        assert_eq!(session.heap.quiet_ticks(), 1);
        assert!(matches!(head(), ops::Scalar::Int(3)));
        session.heap.collect();
        let budget = session.heap.quiet_ticks();
        assert!(matches!(advance(), Some(Value::Int(4))));
        assert_eq!(session.heap.quiet_ticks(), budget - 2);
        assert!(advance().is_none());
        assert!(matches!(head(), ops::Scalar::Int(6)));
        assert_eq!(session.heap.quiet_ticks(), budget - 4);
        let context = vm.callback_context();
        assert!(context.advance(&iter).unwrap_err().contains("zero"));
        assert!(matches!(
            context.advance(&iter).unwrap(),
            Some(Value::Int(-4))
        ));
        assert!(context.advance(&iter).unwrap().is_none());
    }

    #[test]
    fn cached_binary_map_checks_depth_and_both_pulls_before_advancing() {
        let mut vm = Interpreter::default();
        let text = "let rows=map(|x:int,y:int|x*y, range(1,8), range(2,9), strict:true);
        assert(next(rows)==2); rows";
        let ast = u_syntax::parse("pairs.u", text).unwrap();
        let Value::Iterator(rows) = vm.run(&ast, "pairs.u", text).unwrap() else {
            panic!("expected a cursor")
        };
        let session = &vm.session;
        let advance = || session.native_callback_item(&rows.borrow(), &session.heap.scalar_pass());
        let budget = session.heap.quiet_ticks();
        {
            let _deep = session.reserve_depth(NESTING_LIMIT - 3).unwrap();
            assert!(advance().is_none());
        }
        assert_eq!(session.heap.quiet_ticks(), budget);
        assert!(matches!(advance(), Some(Value::Int(6))));
        assert_eq!(session.heap.quiet_ticks(), budget - 2);
        while session.heap.quiet_ticks() > 1 {
            session.heap.safepoint();
        }
        assert!(advance().is_none());
        assert_eq!(session.heap.quiet_ticks(), 1);
        session.heap.collect();
        assert!(matches!(advance(), Some(Value::Int(12))));
    }
}
