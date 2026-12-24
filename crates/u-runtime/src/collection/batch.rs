//! Stage native array writes without borrowing the destination across pulls,
//! conversions or host callbacks. Only the caller commits the finished batch.
use super::*;

pub(crate) struct ArrayBatch<'a> {
    session: &'a Session,
    target: &'a Array,
    element: Option<Hint>,
    items: Vec<Value>,
}

impl<'a> ArrayBatch<'a> {
    pub(crate) fn new(session: &'a Session, target: &'a Array) -> Self {
        Self {
            session,
            target,
            element: None,
            items: Vec::new(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    // A callback may narrow an untyped allocation through a reference, even
    // on the final pull. Validate the pending prefix against the new type.
    // Once concrete, the allocation's element contract cannot change.
    fn refresh(&mut self) -> Result<(), String> {
        if self.element.is_none()
            && let Some(hint) = self.session.array_element_hint(self.target)
            && hint.ty != Type::Any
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
            let cursor = self.iterate(source, s, span)?;
            while let Some(item) = self.pull(&cursor, s, span)? {
                s.at(span, batch.push(item))?;
            }
        }
        let items = s.at(span, batch.finish())?;
        self.heap.track(target);
        target.borrow_mut().extend(items);
        Ok(())
    }
}
