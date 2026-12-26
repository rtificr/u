//! Map one already-pulled key through a native dictionary. A setdefault is
//! an effect, so this plan belongs only on the consuming path, never a peek.
use super::*;
use indexmap::map::Entry;

#[cfg(test)]
mod tests;

pub(super) struct Lookup {
    receiver: Weak<RefCell<Binding>>,
    revision: Rc<()>,
    row_type: Type,
    insert: bool,
    fallback: Fallback,
}

enum Fallback {
    Scalar(Scalar),
    Text(String),
    Length,
}

impl Fallback {
    fn value(&self, len: usize) -> Value {
        match self {
            Self::Scalar(value) => value.value(),
            Self::Text(text) => Value::Str(text.clone()),
            Self::Length => Value::Int(len as i64),
        }
    }
}

// A nested result might require a depth check, detachment or a finalizer.
fn primitive(value: &Value) -> bool {
    matches!(value, Value::Str(_)) || Scalar::from_value(value).is_some()
}

impl Lookup {
    pub(super) fn compile(
        session: &Session,
        frame: &Frame,
        clause: &ComprehensionClause,
        element: &Expr,
    ) -> Option<Self> {
        let BindingPattern::Name(row, span) = &clause.binding else {
            return None;
        };
        if session.config.borrow().engine != Engine::Auto
            || row == "_"
            || !clause.filters.is_empty()
        {
            return None;
        }
        let ExprKind::Call { callee, args } = &element.kind else {
            return None;
        };
        let Callee {
            binding: receiver,
            member: Some(name @ ("get" | "getOrInsert" | "get_or_insert" | "setdefault")),
        } = Callee::parse(callee)?
        else {
            return None;
        };
        let (first, rest) = args.split_first()?;
        if receiver == row
            || !matches!(&first.value.kind, ExprKind::Name(key) if key == row)
            || args
                .iter()
                .any(|arg| arg.spread.is_some() || arg.name.is_some())
        {
            return None;
        }
        // A suspended comprehension captures the visible cells, including
        // wildcard fallbacks. Keep their identity without retaining the frame.
        let cell = frame.env.binding(receiver)?;
        let binding = cell.try_borrow().ok()?;
        if binding.dynamic_import || !matches!(binding.value, Value::Dict(_)) {
            return None;
        }
        contract::method(&binding.value, name)?;
        // Arguments are eager on hits too. Only the same native receiver's
        // length and primitive literals can run without arbitrary effects.
        let fallback = match rest {
            [] if name == "get" => Fallback::Scalar(Scalar::Unit),
            [arg] => match &arg.value.kind {
                ExprKind::Str(text) => Fallback::Text(text.clone()),
                ExprKind::Call { callee, args } if args.is_empty() => {
                    let length = Callee::parse(callee)?;
                    if length.binding != receiver || length.member != Some("len") {
                        return None;
                    }
                    contract::method(&binding.value, "len")?;
                    Fallback::Length
                }
                _ => Fallback::Scalar(leaf::literal(&arg.value)?),
            },
            _ => return None,
        };
        Some(Self {
            receiver: Rc::downgrade(&cell),
            revision: session.config.borrow().inferred_revision.clone(),
            row_type: session.inferred(&frame.source, span).unwrap_or(Type::Any),
            insert: name != "get",
            fallback,
        })
    }

    pub(super) fn evaluate(&self, session: &Session, item: &Value) -> Option<Value> {
        let config = session.config.borrow();
        if config.engine != Engine::Auto
            || !Rc::ptr_eq(&config.inferred_revision, &self.revision)
            || !contract::unchanged(&self.row_type, item)
        {
            return None;
        }
        // One call, three levels of method dispatch and two for narrowing.
        // An eager length default runs separately and needs only five.
        let _depth = session.reserve_depth(6).ok()?;
        let cell = self.receiver.upgrade()?;
        let binding = cell.try_borrow().ok()?;
        let Value::Dict(dict) = &binding.value else {
            return None;
        };
        if binding.dynamic_import {
            return None;
        }
        let ty = session.types.dict_type(dict)?;
        let Type::Dict(key_type, value_type) = &*ty else {
            return None;
        };
        if !contract::unchanged(key_type, item) {
            return None;
        }
        let key = key(item).ok()?;
        if !self.insert {
            let entries = dict.try_borrow().ok()?;
            // get never narrows the default to the stored value type.
            return match entries.get(&key) {
                Some(value) => primitive(value).then(|| value.clone()),
                None => Some(self.fallback.value(entries.len())),
            };
        }
        // setdefault tracks the dictionary and checks the default even on
        // hits. Leave a collecting tick or any conversion to the interpreter.
        if session.heap.quiet_ticks() == 0 {
            return None;
        }
        let mut entries = dict.try_borrow_mut().ok()?;
        let fallback = self.fallback.value(entries.len());
        if !contract::unchanged(value_type, &fallback) {
            return None;
        }
        let entry = entries.entry(key);
        if let Entry::Occupied(hit) = &entry
            && !primitive(hit.get())
        {
            return None;
        }
        session.heap.track(dict);
        Some(entry.or_insert(fallback).clone())
    }
}
