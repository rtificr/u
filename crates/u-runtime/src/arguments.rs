//! Call-site expansion shares U iteration and backend mapping protocols.
use super::*;
use u_syntax::Spread;

// A mistaken infinite stream must not turn a call into an unbounded buffer.
const ARGUMENT_LIMIT: usize = 1_000_000;

/// U parameters and insertion methods take owned data. Read-only
/// primitives (identity search, selecting a winner, opening a cursor) and
/// host calls must be able to observe the original objects.
#[derive(Clone, Copy)]
pub(super) enum Passing {
    Value,
    Handle,
    /// A native size query cannot retain, mutate or return its input.
    Size,
}

impl Passing {
    pub(super) fn for_call(mut callable: &Value) -> Self {
        while let Value::CheckedFunction(f) = callable {
            callable = &f.inner;
        }
        match callable {
            Value::Builtin(Builtin::Len) => Self::Size,
            Value::UnboundMethod(MethodOwner::Native("Array" | "Dict" | "str"), name)
                if matches!(name.as_str(), "len" | "isEmpty") =>
            {
                Self::Size
            }
            // A membership or equality query compares the original objects.
            // Separately duplicating a row and the needle would turn a hit
            // into a miss for classes whose equality is identity.
            Value::UnboundMethod(MethodOwner::Native("Array"), name)
                if matches!(name.as_str(), "contains" | "indexOf" | "findIndex") =>
            {
                Self::Handle
            }
            Value::UnboundMethod(MethodOwner::Native("any"), name) if name == "eq" => Self::Handle,
            Value::Function(_)
            | Value::UnboundMethod(..)
            | Value::BoundMethod(..)
            | Value::BoundEnumMethod(..)
            | Value::Class(_)
            | Value::Instance(_)
            | Value::TagConstructor(..) => Self::Value,
            Value::Method(_, name)
                if matches!(
                    name.as_str(),
                    "append"
                        | "push"
                        | "extend"
                        | "insert"
                        | "update"
                        | "get"
                        | "getOr"
                        | "getOrInsert"
                        | "setdefault"
                ) =>
            {
                Self::Value
            }
            _ => Self::Handle,
        }
    }

    pub(super) fn capture(
        self,
        session: &Session,
        value: Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        match self {
            Self::Value => s.at(span, session.parameter_value(value)),
            Self::Handle => Session::detached_value(value, s, span),
            Self::Size => {
                // Use the allocation's contract, not an expression hint.
                // Dynamic and nested values still require the depth guard.
                if value.has_value_children() && !session.types.flat_collection(&value) {
                    s.at(span, value.check_depth())?;
                }
                Ok(value)
            }
        }
    }
}

impl CallArgs {
    pub(super) fn insert_keyword(
        &mut self,
        name: String,
        value: Value,
        source: &Source,
        span: &Span,
    ) -> Outcome<()> {
        use indexmap::map::Entry;
        match self.named.entry(name) {
            Entry::Occupied(entry) => {
                Err(source.error(span, format!("duplicate named argument `{}`", entry.key())))
            }
            Entry::Vacant(entry) => {
                entry.insert(value);
                Ok(())
            }
        }
    }
}

impl Session {
    /// Check only the values emitted by this operand, in source order.
    /// Prior values have already been narrowed, including wrapped callbacks.
    pub(super) fn check_emitted(
        &self,
        args: &mut CallArgs,
        (positional, named): (usize, usize),
        matcher: &mut u_types::ArgumentMatcher<'_>,
        source: &Source,
        span: &Span,
    ) -> Outcome<()> {
        let mut check = |label: Option<&str>, value: &mut Value| -> Outcome<()> {
            let expected = source.at(span, matcher.next_type(label))?;
            if matcher.requires_exact_numeric() {
                if !matches!(
                    (expected, &*value),
                    (Type::Int, Value::Int(_)) | (Type::Float, Value::Float(_))
                ) {
                    return Err(source.error(
                        span,
                        format!("expected {expected} C argument, found {}", value.kind()),
                    ));
                }
                return Ok(());
            }
            let raw = std::mem::replace(value, Value::Unit);
            *value = source.at(span, self.coerce(expected, raw))?;
            Ok(())
        };
        for item in &mut args.positional[positional..] {
            check(None, item)?;
        }
        for (label, item) in args.named.iter_mut().skip(named) {
            check(Some(label), item)?;
        }
        Ok(())
    }

    pub(super) fn expand_argument(
        &self,
        values: &mut CallArgs,
        kind: Spread,
        value: Value,
        passing: Passing,
        source: &Source,
        span: &Span,
    ) -> Outcome<()> {
        let reserve = |args: &CallArgs, count: usize| {
            if args
                .positional
                .len()
                .saturating_add(args.named.len())
                .saturating_add(count)
                > ARGUMENT_LIMIT
            {
                return Err(source.error(span, "argument expansion exceeds one million values"));
            }
            Ok(())
        };
        match kind {
            Spread::Positional => match value {
                Value::Tuple(items) => {
                    reserve(values, items.len())?;
                    for item in items {
                        values
                            .positional
                            .push(passing.capture(self, item, source, span)?);
                    }
                }
                Value::Array(array) => {
                    reserve(values, array.borrow().len())?;
                    let items = Rc::try_unwrap(array)
                        .map(RefCell::into_inner)
                        .unwrap_or_else(|a| a.borrow().clone());
                    for item in items {
                        values
                            .positional
                            .push(passing.capture(self, item, source, span)?);
                    }
                }
                other => {
                    let iter = self.iterate(other, source, span)?;
                    while let Some(item) = self.pull(&iter, source, span)? {
                        reserve(values, 1)?;
                        values
                            .positional
                            .push(passing.capture(self, item, source, span)?);
                    }
                }
            },
            Spread::Keyword => match value {
                Value::Dict(dict) => {
                    reserve(values, dict.borrow().len())?;
                    let items = Rc::try_unwrap(dict)
                        .map(RefCell::into_inner)
                        .unwrap_or_else(|d| d.borrow().clone());
                    for (key, value) in items {
                        let Key::S(name) = key else {
                            return Err(
                                source.error(span, "keyword expansion requires string keys")
                            );
                        };
                        let value = passing.capture(self, value, source, span)?;
                        values.insert_keyword(name, value, source, span)?;
                    }
                }
                Value::Foreign(object) => {
                    let entries = source.at(span, object.keyword_items())?;
                    reserve(values, entries.len())?;
                    for (name, value) in entries {
                        let value = passing.capture(self, value, source, span)?;
                        values.insert_keyword(name, value, source, span)?;
                    }
                }
                _ => {
                    return Err(
                        source.error(span, "keyword expansion requires a string-keyed mapping")
                    );
                }
            },
        }
        Ok(())
    }
}
