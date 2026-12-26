//! Stage dictionary writes in pull order. Every pair must be valid, even
//! when a later pair will overwrite its value.
use super::*;
use foreign::{ContainerKind, SnapshotError};

struct Entries<'a> {
    session: &'a Session,
    target: &'a Dict,
    hints: Option<(Hint, Hint)>,
    pending: Vec<(Key, Value)>,
}

impl Entries<'_> {
    // A pull, conversion, or finalizer may acquire a typed reference to
    // previously dynamic storage. Recheck the prefix once that happens.
    fn refresh(&mut self) -> Result<(), String> {
        if self
            .hints
            .as_ref()
            .is_none_or(|(k, v)| k.can_refine() || v.can_refine())
            && let Some((k, v)) = self.session.dict_element_hints(self.target)
            && self
                .hints
                .as_ref()
                .is_none_or(|(a, b)| !a.unchanged(&k) || !b.unchanged(&v))
        {
            for (key, value) in &mut self.pending {
                self.session.narrow(Some(&k), value_for_key(key))?;
                let input = std::mem::replace(value, Value::Unit);
                *value = self.session.narrow(Some(&v), input)?;
                value.check_destination(self.target)?;
            }
            self.hints = Some((k, v));
        }
        Ok(())
    }

    fn push(&mut self, name: Value, value: Value) -> Result<(), String> {
        self.refresh()?;
        let name = self
            .session
            .narrow(self.hints.as_ref().map(|h| &h.0), name)?;
        let index = key(&name)?;
        let value = self
            .session
            .narrow(self.hints.as_ref().map(|h| &h.1), value)?;
        value.check_destination(self.target)?;
        self.pending.push((index, value));
        Ok(())
    }

    fn commit(mut self) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        self.session.heap.track(self.target);
        self.refresh()?;
        // Replaced values may have finalizers. Publish the entire update
        // before releasing any of them, including intermediate duplicates.
        let mut replaced = Vec::new();
        {
            self.session.slots.replaced(self.target);
            let mut target = self.target.borrow_mut();
            for (key, value) in self.pending {
                if let Some(old) = target.insert(key, value) {
                    replaced.push(old);
                }
            }
        }
        drop(replaced);
        Ok(())
    }
}

impl Session {
    pub(super) fn update_dict(
        &self,
        target: &Dict,
        source: Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<()> {
        let live = matches!(
            source,
            Value::Iterator(_) | Value::Foreign(_) | Value::Instance(_)
        );
        // A retained Python dict iterates keys. Read its native mapping
        // snapshot instead. Other host cursors keep their normal protocol.
        let source = if let Value::Foreign(object) = &source {
            match object.container_snapshot(ContainerKind::Dict, &self.context) {
                Ok(mapping @ Value::Dict(_)) => mapping,
                Ok(_) => return Err(s.error(span, "expected a dictionary snapshot")),
                Err(SnapshotError::Unsupported) => source,
                Err(SnapshotError::Rejected(reason)) => return Err(s.error(span, reason)),
                Err(SnapshotError::Host(error)) => return Err(s.error(span, error)),
            }
        } else {
            source
        };
        s.at(span, source.check_depth())?;
        let mut entries = Entries {
            session: self,
            target,
            hints: None,
            pending: Vec::new(),
        };
        let cursor = self.iterate(source, s, span)?;
        while let Some(mut row) = self.pull(&cursor, s, span)? {
            let _depth = self.enter(s, span)?;
            let live_row = live
                || matches!(
                    row,
                    Value::Iterator(_) | Value::Foreign(_) | Value::Instance(_)
                );
            s.at(span, row.check_depth())?;
            if matches!(row, Value::Tuple(_)) {
                row.detach();
            }
            let [key, value] = self
                .exact_values(row, 2, s, span)?
                .try_into()
                .expect("checked pair width");
            let value = if live_row {
                s.at(span, self.parameter_value(value))?
            } else {
                value
            };
            s.at(span, entries.push(key, value))?;
        }
        drop(cursor);
        s.at(span, entries.commit())
    }
}
