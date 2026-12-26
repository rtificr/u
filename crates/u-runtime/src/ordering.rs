//! Streaming extrema, stable sorting, and backward cursors over native
//! sequences. No user code or fallible work runs inside Rust's comparator.
use super::*;
use std::cmp::Ordering;

#[derive(PartialEq)]
enum Domain {
    Number,
    Text,
    Flag,
}

fn validate(value: &Value, domain: &mut Option<Domain>, name: &str) -> Result<(), String> {
    let kind = match value {
        Value::Float(_) | Value::Int(_) => Domain::Number,
        Value::Str(_) => Domain::Text,
        Value::Bool(_) => Domain::Flag,
        _ => {
            return Err(format!(
                "{name} needs a numeric, str or bool key, found {}",
                value.kind()
            ));
        }
    };
    if domain.as_ref().is_some_and(|d| *d != kind) {
        return Err(format!("{name} cannot mix numeric, str and bool keys"));
    }
    *domain = Some(kind);
    Ok(())
}

// All keys belong to a single validated domain. Numeric ties include
// -0.0 and +0.0, and comparisons with integers do not round through f64.
fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Some(x.cmp(y)),
        (Value::Float(x), Value::Float(y)) => x.partial_cmp(y),
        (Value::Int(x), Value::Float(y)) => ops::mixed_order(*x, *y),
        (Value::Float(x), Value::Int(y)) => ops::mixed_order(*y, *x).map(Ordering::reverse),
        (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
        (Value::Bool(x), Value::Bool(y)) => Some(x.cmp(y)),
        _ => unreachable!("validated key domain"),
    }
}

fn operand(args: CallArgs, s: &Source, span: &Span, expected: &str) -> Outcome<Value> {
    if let Some(name) = args.named.keys().next() {
        return Err(s.error(span, format!("unknown named argument `{name}`")));
    }
    let [value]: [Value; 1] = args
        .positional
        .try_into()
        .map_err(|_| s.error(span, expected))?;
    Ok(value)
}

struct SortOptions<'a> {
    name: &'a str,
    key: Option<Value>,
    reverse: bool,
}

impl<'a> SortOptions<'a> {
    // Validate known arities even for an empty array, where the normal
    // argument binder will never run. Host callbacks keep their own binder.
    fn accepts_item(key: &Value) -> bool {
        match key {
            Value::Method(receiver, name) => {
                contract::method(receiver, name).is_some_and(|params| params.len() == 1)
            }
            Value::Builtin(Builtin::Map | Builtin::Filter | Builtin::Batched) => false,
            _ => key.accepts_positional(1),
        }
    }

    fn parse(name: &'a str, args: &mut CallArgs) -> Result<Self, String> {
        let key = args.named.shift_remove("key");
        if let Some(callback) = &key {
            if !callback.is_callable() {
                return Err(format!("{name} key must be callable"));
            }
            if name != "sorted" && !Self::accepts_item(callback) {
                return Err(format!("{name} key must accept one positional argument"));
            }
        }
        let reverse = match args.named.shift_remove("reverse") {
            None => false,
            Some(Value::Bool(flag)) => flag,
            _ => return Err(format!("{name} reverse must be bool")),
        };
        if let Some(label) = args.named.keys().next() {
            return Err(format!("unknown named argument `{label}`"));
        }
        Ok(Self { name, key, reverse })
    }

    fn validate(&self, score: &Value, domain: &mut Option<Domain>) -> Result<(), String> {
        if matches!(score, Value::Float(x) if x.is_nan()) {
            return Err(format!("{} cannot order NaN", self.name));
        }
        validate(score, domain, self.name)
    }

    fn validate_items(&self, items: &[Value]) -> Result<(), String> {
        let mut domain = None;
        items
            .iter()
            .try_for_each(|item| self.validate(item, &mut domain))
    }

    fn order(&self, a: &Value, b: &Value) -> Ordering {
        (if self.reverse {
            compare(b, a)
        } else {
            compare(a, b)
        })
        .expect("validated sort keys")
    }

    fn ordered(&self, a: &Value, b: &Value) -> bool {
        self.order(a, b) != Ordering::Greater
    }
}

/// A pure projection of a single parameter, e.g. `|row| row[-1]`.
/// Keep only the immutable signature. Each item still has to prove that
/// binding, indexing and returning the key require no conversions or hooks.
struct TupleKey<'a> {
    column: i64,
    fields: Option<&'a [Type]>,
    result: Option<&'a Type>,
}

impl<'a> TupleKey<'a> {
    fn parse(callback: &'a Value) -> Option<Self> {
        use u_syntax::ParameterKind::{PositionalOnly, PositionalOrNamed};
        let Value::Function(fun) = callback else {
            return None;
        };
        let [(param, ty)] = fun.params.as_slice() else {
            return None;
        };
        if !fun.parameters.is_empty()
            || !matches!(fun.specs.first()?.kind, PositionalOnly | PositionalOrNamed)
        {
            return None;
        }
        let generator::Body::Ordinary(body) = &fun.body else {
            return None;
        };
        let body = match &body.kind {
            ExprKind::Block(items) => match items.as_slice() {
                [
                    Stmt::Expr(expr)
                    | Stmt::Return {
                        value: Some(expr), ..
                    },
                ] => &expr.kind,
                _ => return None,
            },
            kind => kind,
        };
        let ExprKind::Index { target, index } = body else {
            return None;
        };
        if !matches!(&target.kind, ExprKind::Name(name) if name == param) {
            return None;
        }
        let column = match &index.kind {
            ExprKind::Int(i) => *i,
            ExprKind::Unary {
                op: UnaryOp::Neg,
                expr,
            } => {
                let ExprKind::Int(i) = expr.kind else {
                    return None;
                };
                let ops::Scalar::Int(n) = ops::Scalar::Int(i).unary(UnaryOp::Neg).ok()? else {
                    return None;
                };
                n
            }
            _ => return None,
        };
        let fields = match ty {
            Type::Any => None,
            Type::Tuple(types) => Some(types.as_slice()),
            _ => return None,
        };
        Some(Self {
            column,
            fields,
            result: fun.result.as_ref(),
        })
    }

    fn project(&self, session: &Session, item: &Value) -> Option<Value> {
        let Value::Tuple(row) = item else {
            return None;
        };
        // call_for costs three levels. Either a tuple contract and its
        // field, or a block, index, unary minus and literal need four more.
        if session.config.borrow().engine != Engine::Auto
            || session.depth.get() + 7 > NESTING_LIMIT
            || self.fields.is_some_and(|types| types.len() != row.len())
        {
            return None;
        }
        // A generic may resolve to a different contract in the captured
        // scope. Only exact primitive or dynamic contracts are transparent.
        let exact = |ty: &Type, value: &Value| {
            !matches!(ty, Type::Generic(_)) && contract::unchanged(ty, value)
        };
        for (i, field) in row.iter().enumerate() {
            if !matches!(
                field,
                Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Str(_) | Value::Unit
            ) || self.fields.is_some_and(|types| !exact(&types[i], field))
            {
                return None;
            }
        }
        let key = row.get(place::index(self.column, row.len())?)?;
        self.result
            .is_none_or(|ty| exact(ty, key))
            .then(|| key.clone())
    }
}

impl Session {
    /// Misses resume the ordinary call on the same item. Neither shortcut
    /// runs user code or crosses a collection safepoint.
    fn ordering_key<'a>(
        &'a self,
        key: &'a Value,
        s: &'a Source,
        span: &'a Span,
    ) -> impl Fn(&Value) -> Outcome<Value> + 'a {
        let tuple = TupleKey::parse(key);
        move |item| {
            if let Some(score) = tuple.as_ref().and_then(|plan| plan.project(self, item)) {
                return Ok(score);
            }
            if let Some(score) = self.scalar_callback(key, std::slice::from_ref(item)) {
                return Ok(score.value());
            }
            self.call(
                key.clone(),
                CallArgs::positional([item.clone()]),
                s,
                span,
                None,
            )
        }
    }

    /// Keep the original item and, for keyed calls, the score already
    /// computed for it. Never pull the next item before finishing the key.
    pub(super) fn extremum(
        &self,
        kind: Builtin,
        mut args: CallArgs,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let (name, desired) = match kind {
            Builtin::Min => ("min", Ordering::Less),
            Builtin::Max => ("max", Ordering::Greater),
            _ => unreachable!("extremum"),
        };
        let key = args.named.shift_remove("key");
        let fallback = args.named.shift_remove("default");
        if let Some(label) = args.named.keys().next() {
            return Err(s.error(span, format!("unknown named argument `{label}`")));
        }
        if key.as_ref().is_some_and(|f| !f.is_callable()) {
            return Err(s.error(span, format!("{name} key must be callable")));
        }
        let mut values = args.positional.into_iter();
        let cursor = match values.len() {
            0 => {
                return Err(s.error(
                    span,
                    format!("{name} expects an iterable or two or more values"),
                ));
            }
            1 => Some(self.iterate(values.next().expect("one operand"), s, span)?),
            _ if fallback.is_some() => {
                return Err(s.error(span, format!("{name} default requires a single iterable")));
            }
            _ => None,
        };
        let evaluate = key.as_ref().map(|f| self.ordering_key(f, s, span));
        let mut domain = None;
        let mut winner: Option<(Value, Option<Value>)> = None;
        while let Some(item) = match &cursor {
            Some(iter) => self.pull(iter, s, span)?,
            None => values.next(),
        } {
            let score = evaluate.as_ref().map(|score| score(&item)).transpose()?;
            let candidate = score.as_ref().unwrap_or(&item);
            s.at(span, validate(candidate, &mut domain, name))?;
            // Strict comparison keeps the first tie and leaves NaN unordered.
            if winner.as_ref().is_none_or(|(best, rank)| {
                compare(candidate, rank.as_ref().unwrap_or(best)) == Some(desired)
            }) {
                winner = Some((item, score));
            }
        }
        winner
            .map(|(item, _)| item)
            .or(fallback)
            .ok_or_else(|| s.error(span, format!("{name} of empty iterable")))
    }

    pub(super) fn sorted(&self, mut args: CallArgs, s: &Source, span: &Span) -> Outcome<Value> {
        let sort = s.at(span, SortOptions::parse("sorted", &mut args))?;
        let source = operand(
            args,
            s,
            span,
            "sorted expects one iterable and optional named key and reverse",
        )?;

        // Finish pulling before calling any key. A key is free to reenter U,
        // including advancing the original cursor or changing its source.
        let mut items = self.gather(source, s, span)?;
        self.order_items(&sort, &mut items, s, span)?;
        Ok(Value::Array(Rc::new(RefCell::new(items))))
    }

    pub(super) fn order_array(
        &self,
        receiver: Value,
        name: &str,
        mut args: CallArgs,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let sort = s.at(span, SortOptions::parse(name, &mut args))?;
        if !args.positional.is_empty() {
            return Err(s.error(
                span,
                format!("{name} accepts only named key and reverse arguments"),
            ));
        }

        let array = match receiver {
            Value::Array(array) if name == "as_sorted" => {
                let view = ArrayView::new(ViewSource::Array(array), &self.slots);
                return self.order_view(view, &sort, s, span);
            }
            Value::View(view) if matches!(name, "as_sorted" | "sort") => {
                return self.order_view(view, &sort, s, span);
            }
            Value::Array(array) => array,
            Value::View(view) => s.at(span, self.view_array(&view))?,
            _ => unreachable!("linked array method"),
        };
        // Primitive keys need no user calls. Validate every element before
        // any rearrangement, even for a singleton or an early inversion.
        let borrowed = |_| s.error(span, "cannot sort a borrowed array");
        if sort.key.is_none() && name == "is_sorted" {
            let items = array
                .try_borrow()
                .map_err(|_| s.error(span, "cannot inspect a borrowed array"))?;
            s.at(span, sort.validate_items(&items))?;
            return Ok(Value::Bool(items.is_sorted_by(|a, b| sort.ordered(a, b))));
        }
        if sort.key.is_none() && name == "sort" {
            let mut items = array.try_borrow_mut().map_err(borrowed)?;
            self.order_items(&sort, &mut items, s, span)?;
            if items.len() > 1 {
                self.slots.shift(&array, 0);
            }
            return Ok(Value::Unit);
        }

        // Only the outer order is captured. Receiver mutations from a key
        // are visible, but a pending in-place sort cannot overwrite them.
        let watch = (name == "sort").then(|| self.slots.watch_order(&array));
        let mut items = array
            .try_borrow()
            .map_err(|_| s.error(span, "cannot inspect a borrowed array"))?
            .clone();
        // A callback can clear the receiver and then give it a narrower
        // contract. The old rows are certified only by the original one.
        let output = (name == "to_sorted").then(|| {
            let target = Array::default();
            self.types
                .inherit(&Value::Array(array.clone()), &Value::Array(target.clone()));
            target
        });
        if let Some(ordered) = self.order_items(&sort, &mut items, s, span)? {
            return Ok(Value::Bool(ordered));
        }
        if let Some(watch) = watch {
            // Appending preserves all existing slot watches. Detect it by
            // length, including appends from optimized loops.
            let mut target = array.try_borrow_mut().map_err(borrowed)?;
            if !watch.get() || target.len() != items.len() {
                return Err(s.error(span, "array modified during sort"));
            }
            if items.len() > 1 {
                self.slots.shift(&array, 0);
                std::mem::swap(&mut *target, &mut items);
            }
            return Ok(Value::Unit);
        }
        let output = output.expect("value-producing sort");
        *output.borrow_mut() = items;
        Ok(Value::Array(output))
    }

    // A view is an ordering of slots. Keep equal keys in their original
    // order and never infer a slot from equality or object identity.
    fn order_view(
        &self,
        view: ArrayView,
        sort: &SortOptions<'_>,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        s.at(span, view.check())?;
        let mut positions: Vec<usize> = (0..view.len()).collect();
        if let Some(key) = &sort.key {
            let watches = view.watch_sort(&self.slots);
            let owner_len = view.owner_len();
            let evaluate = self.ordering_key(key, s, span);
            let mut scores = Vec::with_capacity(view.len());
            let mut domain = None;
            for i in 0..view.len() {
                let item = s.at(span, view.get(i))?;
                s.at(span, item.check_depth())?;
                let score = evaluate(&item)?;
                s.at(span, sort.validate(&score, &mut domain))?;
                if watches.iter().any(|watch| !watch.get())
                    || view.owner_len() != owner_len
                    || view.check().is_err()
                {
                    return Err(s.error(span, "array modified during sort"));
                }
                scores.push(score);
            }
            positions.sort_by(|&a, &b| sort.order(&scores[a], &scores[b]));
        } else if let ViewSource::Array(array) = &view.source {
            let items = array
                .try_borrow()
                .map_err(|_| s.error(span, "cannot inspect a borrowed array"))?;
            s.at(span, sort.validate_items(&items[..view.len()]))?;
            view.with_positions(|position| {
                positions.sort_by(|&a, &b| sort.order(&items[position(a)], &items[position(b)]));
            });
        } else {
            let items = s.at(span, view.snapshot())?;
            s.at(span, sort.validate_items(&items))?;
            positions.sort_by(|&a, &b| sort.order(&items[a], &items[b]));
        }
        Ok(view.reorder(positions, &self.slots, sort.name == "sort"))
    }

    /// Return the predicate for is_sorted, otherwise stably reorder items.
    /// With a user key, callers supply owned, unpublished storage.
    fn order_items(
        &self,
        sort: &SortOptions<'_>,
        items: &mut Vec<Value>,
        s: &Source,
        span: &Span,
    ) -> Outcome<Option<bool>> {
        if let Some(key) = &sort.key {
            let evaluate = self.ordering_key(key, s, span);
            let mut domain = None;
            let mut score = |item: &Value| -> Outcome<Value> {
                s.at(span, item.check_depth())?;
                let score = evaluate(item)?;
                s.at(span, sort.validate(&score, &mut domain))?;
                Ok(score)
            };
            if sort.name == "is_sorted" {
                let mut result = true;
                let mut previous = None;
                for item in items.iter() {
                    let current = score(item)?;
                    if let Some(last) = &previous {
                        result &= sort.ordered(last, &current);
                    }
                    previous = Some(current);
                }
                return Ok(Some(result));
            }
            let mut rows = Vec::with_capacity(items.len());
            // Consume the input buffer before stable sorting allocates its
            // scratch space. Keeping an emptied Vec here costs a row copy's
            // worth of extra capacity throughout the sort.
            for item in std::mem::take(items) {
                rows.push((score(&item)?, item));
            }
            rows.sort_by(|a, b| sort.order(&a.0, &b.0));
            *items = rows.into_iter().map(|(_, value)| value).collect();
        } else {
            s.at(span, sort.validate_items(items))?;
            items.sort_by(|a, b| sort.order(a, b));
        }
        Ok(None)
    }

    pub(super) fn reversed(&self, args: CallArgs, s: &Source, span: &Span) -> Outcome<Value> {
        let source = operand(args, s, span, "reversed expects one sequence")?;
        let cursor = match source {
            Value::Str(text) => NativeIterator::BackText(text),
            Value::Array(array) => NativeIterator::BackValues(snapshot_items(array).into_iter()),
            Value::Tuple(mut items) => {
                items.iter_mut().for_each(Value::detach);
                NativeIterator::BackValues(items.into_iter())
            }
            _ => return Err(s.error(span, "reversed expects an array, tuple or str")),
        };
        let cursor = Rc::new(RefCell::new(cursor));
        self.heap.track(&cursor);
        Ok(Value::Iterator(cursor))
    }
}

#[cfg(test)]
mod tests;
