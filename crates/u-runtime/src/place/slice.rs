//! Native subsequences are value snapshots. A plain write resolves its
//! target once, validates the complete replacement and only then mutates it.
//! Assignment to a Python/host slice stays entirely under that host's control.
use super::*;

#[derive(Clone, Copy)]
struct Selection {
    start: usize,
    count: usize,
    step: i128,
}

impl Selection {
    // Signed endpoints clamp to the sequence. i128 can represent the full
    // negative stride, including the magnitude of i64::MIN.
    fn new(range: Value, length: impl FnOnce() -> usize) -> Result<Self, String> {
        let Value::Slice { start, stop, step } = range else {
            unreachable!("slice")
        };
        let component = |part: Option<Box<Value>>| -> Result<Option<i128>, String> {
            match part.as_deref() {
                Some(bound) => bound
                    .integer_index("slice bounds must be integers")
                    .map(i128::from)
                    .map(Some),
                None => Ok(None),
            }
        };
        let step = component(step)?.unwrap_or(1);
        if step == 0 {
            return Err("slice step cannot be zero".into());
        }
        // Match sequence slicing order. A host index hook can call back
        // into U and resize the receiver, even for a negative endpoint.
        let start = component(start)?;
        let stop = component(stop)?;
        let len = length() as i128;
        let (lower, upper) = if step > 0 { (0, len) } else { (-1, len - 1) };
        let normalize = |n: i128| (if n < 0 { n + len } else { n }).clamp(lower, upper);
        let start = start
            .map(normalize)
            .unwrap_or(if step > 0 { lower } else { upper });
        let stop = stop
            .map(normalize)
            .unwrap_or(if step > 0 { upper } else { lower });

        let distance = if step > 0 { stop - start } else { start - stop };
        let count = if distance > 0 {
            1 + (distance - 1) / step.abs()
        } else {
            0
        };
        Ok(Self {
            start: start.max(0) as usize,
            count: count as usize,
            step,
        })
    }

    fn indices(self) -> impl ExactSizeIterator<Item = usize> + DoubleEndedIterator {
        (0..self.count).map(move |i| (self.start as i128 + i as i128 * self.step) as usize)
    }

    // Any structural edit at or before the highest selected index can
    // retarget a pending write. Empty unit slices pin their insertion gap.
    fn last_slot(self) -> usize {
        if self.step < 0 {
            self.start
        } else {
            self.indices().next_back().unwrap_or(self.start)
        }
    }
}

pub(super) fn read(value: Value, range: Value) -> Result<Value, String> {
    let selection = match &value {
        Value::Array(a) => Selection::new(range, || a.borrow().len()),
        Value::View(view) => Selection::new(range, || view.len()),
        Value::Tuple(t) => Selection::new(range, || t.len()),
        Value::Str(s) => Selection::new(range, || s.chars().count()),
        _ => return Err("value does not support slicing".into()),
    }?;
    let indices = selection.indices();
    let mut result = match value {
        Value::View(view) => {
            view.check()?;
            let items = indices.map(|i| view.get(i)).collect::<Result<_, _>>()?;
            Value::Array(Rc::new(RefCell::new(items)))
        }
        Value::Array(a) => {
            let items = a.borrow();
            Value::Array(Rc::new(RefCell::new(
                indices.map(|i| items[i].clone()).collect(),
            )))
        }
        Value::Tuple(t) => Value::Tuple(indices.map(|i| t[i].clone()).collect()),
        Value::Str(s) => {
            let chars = s.chars().collect::<Vec<_>>();
            Value::Str(indices.map(|i| chars[i]).collect())
        }
        _ => unreachable!("validated slice"),
    };
    // A slice used immediately as a method receiver bypasses the ordinary
    // expression-copy path. Nested collection elements must still be values.
    result.check_depth()?;
    result.detach();
    Ok(result)
}

enum Destination {
    Slot(Place),
    View(ArrayView, Vec<usize>),
    Slice {
        array: Array,
        selection: Selection,
        valid: Rc<Cell<bool>>,
    },
}

impl Session {
    fn destination(&self, target: &Expr, frame: &Frame) -> Outcome<Destination> {
        if let ExprKind::Index {
            target: receiver,
            index,
        } = &target.kind
            && matches!(index.kind, ExprKind::Slice { .. })
        {
            let source = &frame.source;
            let _depth = self.enter(source, &target.span)?;
            let receiver = self.write_receiver(receiver, frame)?;
            let subscript = self.eval(index, frame)?;
            return match receiver {
                Value::View(view) => {
                    let selection =
                        source.at(&index.span, Selection::new(subscript, || view.len()))?;
                    source.at(&index.span, view.check())?;
                    // Pin the actual positions now. A callback in the RHS
                    // can change the order used for subsequent accesses.
                    let positions =
                        view.with_positions(|slot| selection.indices().map(slot).collect());
                    Ok(Destination::View(view, positions))
                }
                Value::Array(array) => {
                    let selection = source.at(
                        &index.span,
                        Selection::new(subscript, || array.borrow().len()),
                    )?;
                    let valid = self.slots.watch(
                        Rc::as_ptr(&array) as usize,
                        Slot::Index(selection.last_slot()),
                    );
                    Ok(Destination::Slice {
                        array,
                        selection,
                        valid,
                    })
                }
                Value::Foreign(object) => Ok(Destination::Slot(Place::ForeignItem(
                    object,
                    Box::new(subscript),
                ))),
                _ => Err(source.error(
                    &target.span,
                    "slice assignment requires an array or writable foreign value",
                )),
            };
        }
        self.place(target, frame).map(Destination::Slot)
    }

    pub(crate) fn assign(
        &self,
        target: &Expr,
        rhs: &Expr,
        frame: &Frame,
        span: &Span,
    ) -> Outcome<Value> {
        let source = &frame.source;
        let destination = self.destination(target, frame)?;
        let value = self.eval(rhs, frame)?;
        let (array, selection, valid) = match destination {
            Destination::Slot(place) => return source.at(span, place.set(self, value)),
            Destination::View(view, positions) => {
                return self.assign_view(&view, &positions, value, source, &rhs.span);
            }
            Destination::Slice {
                array,
                selection,
                valid,
            } => (array, selection, valid),
        };
        let check_target = || {
            if valid.get() {
                Ok(())
            } else {
                Err(source.error(
                    &target.span,
                    "slice target invalidated by a structural collection edit",
                ))
            }
        };
        check_target()?;
        let values = self.iterate(value, source, &rhs.span)?;
        check_target()?;
        let mut staged = collection::ArrayBatch::new(self, &array);
        // Stop at one excess item even for an infinite source. Neither
        // iterator advancement nor narrowing ever holds the array borrow.
        while let Some(item) = self.pull(&values, source, &rhs.span)? {
            check_target()?;
            if selection.step != 1 && staged.len() == selection.count {
                return Err(source.error(
                    &rhs.span,
                    format!(
                        "extended slice expects exactly {} items, got more",
                        selection.count
                    ),
                ));
            }
            source.at(&rhs.span, staged.push(item))?;
            check_target()?;
        }
        drop(values);
        check_target()?;
        let staged = source.at(&rhs.span, staged.finish())?;
        check_target()?;
        let resizing = selection.count != staged.len();
        if resizing && selection.step != 1 {
            return Err(source.error(
                &rhs.span,
                format!(
                    "extended slice expects exactly {} items, got {}",
                    selection.count,
                    staged.len()
                ),
            ));
        }
        let result = Value::Array(Rc::new(RefCell::new(staged.iter().map(copy).collect())));
        source.at(span, result.check_depth())?;
        self.heap.track(&array);
        check_target()?;
        // Drop replaced values after the borrow ends. Host destructors may
        // call back into U and observe the completed assignment.
        let replaced: Vec<Value> = if resizing {
            let end = selection.start + selection.count;
            self.slots.shift(&array, selection.start);
            array
                .borrow_mut()
                .splice(selection.start..end, staged)
                .collect()
        } else {
            if selection.count > 0 {
                self.slots.replaced(&array);
            }
            let mut items = array.borrow_mut();
            selection
                .indices()
                .zip(staged)
                .map(|(i, item)| std::mem::replace(&mut items[i], item))
                .collect()
        };
        drop(replaced);
        Ok(result)
    }

    fn assign_view(
        &self,
        view: &ArrayView,
        positions: &[usize],
        value: Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let check = || s.at(span, view.check());
        check()?;
        let values = self.iterate(value, s, span)?;
        let mut batch = collection::ArrayBatch::for_view(self, &view.source);
        while let Some(item) = self.pull(&values, s, span)? {
            check()?;
            let Some(&pos) = positions.get(batch.len()) else {
                return Err(s.error(span, view::FIXED));
            };
            let item = if let ViewSource::Items(d) = &view.source {
                let key = d.borrow().get_index(pos).expect("live key").0.clone();
                s.at(span, item_value(&key, item))?
            } else {
                item
            };
            s.at(span, batch.push(item))?;
            check()?;
        }
        drop(values);
        check()?;
        if batch.len() != positions.len() {
            return Err(s.error(span, view::FIXED));
        }
        match &view.source {
            ViewSource::Array(a) => self.heap.track(a),
            ViewSource::Values(d) | ViewSource::Items(d) => self.heap.track(d),
        }
        let staged = s.at(span, batch.finish())?;
        check()?;
        let mut result: Vec<Value> = staged.iter().map(copy).collect();
        if let ViewSource::Items(d) = &view.source {
            let entries = d.borrow();
            for (&pos, value) in positions.iter().zip(&mut result) {
                let (key, _) = entries.get_index(pos).expect("live key");
                *value = Value::Tuple(vec![
                    value_for_key(key),
                    std::mem::replace(value, Value::Unit),
                ]);
            }
        }
        let result = Value::Array(Rc::new(RefCell::new(result)));
        s.at(span, result.check_depth())?;
        // All pulls and conversions succeeded. Commit to the original
        // allocation and release old values only after dropping its borrow.
        let mut old = Vec::with_capacity(staged.len());
        if !staged.is_empty() {
            let writes = positions.iter().copied().zip(staged);
            match &view.source {
                ViewSource::Array(a) => {
                    self.slots.replaced(a);
                    let mut items = a.borrow_mut();
                    for (pos, value) in writes {
                        old.push(std::mem::replace(&mut items[pos], value));
                    }
                }
                ViewSource::Values(d) | ViewSource::Items(d) => {
                    self.slots.replaced(d);
                    let mut items = d.borrow_mut();
                    for (pos, value) in writes {
                        let (_, entry) = items.get_index_mut(pos).expect("live key");
                        old.push(std::mem::replace(entry, value));
                    }
                }
            }
        }
        drop(old);
        Ok(result)
    }
}
