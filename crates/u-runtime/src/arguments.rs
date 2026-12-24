//! Call-site expansion shares U iteration and backend mapping protocols.
use super::*;
use u_syntax::Spread;

// A mistaken infinite stream must not turn a call into an unbounded buffer.
const ARGUMENT_LIMIT: usize = 1_000_000;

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
                    values.positional.extend(items);
                }
                Value::Array(array) => {
                    let items = array.borrow();
                    reserve(values, items.len())?;
                    values.positional.extend(items.iter().map(copy));
                }
                other => {
                    let iter = self.iterate(other, source, span)?;
                    while let Some(item) = self.pull(&iter, source, span)? {
                        reserve(values, 1)?;
                        values.positional.push(item);
                    }
                }
            },
            Spread::Keyword => match value {
                Value::Dict(dict) => {
                    let items = dict.borrow();
                    reserve(values, items.len())?;
                    for (key, value) in items.iter() {
                        let Key::S(name) = key else {
                            return Err(
                                source.error(span, "keyword expansion requires string keys")
                            );
                        };
                        values.insert_keyword(name.clone(), copy(value), source, span)?;
                    }
                }
                Value::Foreign(object) => {
                    let entries = source.at(span, object.keyword_items())?;
                    reserve(values, entries.len())?;
                    for (name, value) in entries {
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
