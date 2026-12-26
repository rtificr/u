//! Stage native array writes without borrowing the destination across pulls,
//! conversions or host callbacks. Only the caller commits the finished batch.
use super::*;

enum Target<'a> {
    Array(&'a Array),
    Values(&'a Dict),
}

pub(crate) struct ArrayBatch<'a> {
    session: &'a Session,
    target: Target<'a>,
    element: Option<Hint>,
    items: Vec<Value>,
}

impl<'a> ArrayBatch<'a> {
    pub(crate) fn new(session: &'a Session, target: &'a Array) -> Self {
        Self {
            session,
            target: Target::Array(target),
            element: None,
            items: Vec::new(),
        }
    }

    pub(crate) fn for_view(session: &'a Session, source: &'a ViewSource) -> Self {
        let target = match source {
            ViewSource::Array(a) => Target::Array(a),
            ViewSource::Items(d) | ViewSource::Values(d) => Target::Values(d),
        };
        Self {
            session,
            target,
            element: None,
            items: Vec::new(),
        }
    }

    fn live_hint(&self) -> Option<Hint> {
        match self.target {
            Target::Array(a) => self.session.array_element_hint(a),
            Target::Values(d) => self.session.dict_element_hints(d).map(|(_, v)| v),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    // A callback may narrow an untyped allocation through a reference, even
    // on the final pull. Validate the pending prefix against the new type.
    // Once concrete, the allocation's element contract cannot change.
    fn refresh(&mut self) -> Result<(), String> {
        if self.element.as_ref().is_none_or(Hint::can_refine)
            && let Some(hint) = self.live_hint()
            && hint.ty != Type::Any
            && self
                .element
                .as_ref()
                .is_none_or(|old| !old.unchanged(&hint))
        {
            for item in &mut self.items {
                let input = std::mem::replace(item, Value::Unit);
                *item = self.session.narrow(Some(&hint), input)?;
                item.check_depth_at(1)?;
            }
            self.element = Some(hint);
        }
        Ok(())
    }

    pub(crate) fn push(&mut self, mut item: Value) -> Result<(), String> {
        // A host can reuse a native row for every yield. Snapshot before
        // another pull and keep any nested contracts installed by narrowing.
        item.check_depth_at(1)?;
        item.detach();
        self.push_owned(item)
    }

    fn push_owned(&mut self, mut item: Value) -> Result<(), String> {
        self.refresh()?;
        if let Some(hint) = &self.element {
            item = self.session.narrow(Some(hint), item)?;
            item.check_depth_at(1)?;
        }
        self.items.push(item);
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Vec<Value>, String> {
        self.refresh()?;
        Ok(self.items)
    }
}

impl Session {
    pub(super) fn extend_array(
        &self,
        target: &Array,
        source: Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<()> {
        s.at(span, source.check_depth())?;
        let mut batch = ArrayBatch::new(self, target);
        if let Value::Array(array) = source {
            // Donate the snapshot buffer when possible, including for a
            // direct call on an array with itself as the argument.
            batch.items = snapshot_items(array);
        } else {
            // A cursor itself is shared, but the records it yields for
            // insertion become values before the following pull.
            let live = matches!(
                source,
                Value::Iterator(_) | Value::Foreign(_) | Value::Instance(_)
            );
            let cursor = self.iterate(source, s, span)?;
            while let Some(item) = self.pull(&cursor, s, span)? {
                if live {
                    s.at(span, item.check_depth_at(1))?;
                    let value = s.at(span, self.parameter_value(item))?;
                    s.at(span, batch.push_owned(value))?;
                } else {
                    s.at(span, batch.push(item))?;
                }
            }
        }
        let items = s.at(span, batch.finish())?;
        self.heap.track(target);
        target.borrow_mut().extend(items);
        Ok(())
    }
}
