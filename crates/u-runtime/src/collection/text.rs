//! Literal string operations. Offsets at this boundary are UTF-8 byte
//! positions obtained from scalar boundaries, never arbitrary user indices.
use super::{CallArgs, Outcome, Rc, RefCell, Session, Source, Span, Value};

pub(crate) fn method(text: &str, name: &str, args: &[Value]) -> Result<Value, String> {
    // The declaration has already checked arity. Dynamic arguments still need
    // the same string checks as statically known calls.
    let string = |index: usize| match &args[index] {
        Value::Str(value) => Ok(value.as_str()),
        value => Err(format!("{name}: expected str, found {}", value.kind())),
    };
    Ok(match name {
        "split_lines" | "splitlines" => Value::Array(Rc::new(RefCell::new(split_lines(text)))),
        "to_trimmed" | "strip" => {
            let trimmed = text.trim_matches(whitespace);
            Value::Str(trimmed.to_owned())
        }
        "to_lowercase" | "lower" => Value::Str(text.to_lowercase()),
        "to_uppercase" | "upper" => Value::Str(text.to_uppercase()),
        "starts_with" | "startswith" => Value::Bool(text.starts_with(string(0)?)),
        "ends_with" | "endswith" => Value::Bool(text.ends_with(string(0)?)),
        "contains" => Value::Bool(text.contains(string(0)?)),
        "to_replaced" | "replace" => Value::Str(text.replace(string(0)?, string(1)?)),
        _ => return Err("unknown string method".into()),
    })
}

// CRLF is one boundary. A final boundary closes the last line without
// introducing an extra empty one. Include the Unicode separators and NEL.
fn split_lines(text: &str) -> Vec<Value> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if matches!(ch, '\n'..='\r' | '\x1c'..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            lines.push(Value::Str(text[start..i].to_owned()));
            start = i + ch.len_utf8();
            if ch == '\r' && chars.next_if(|&(_, ch)| ch == '\n').is_some() {
                start += 1;
            }
        }
    }
    if start < text.len() {
        lines.push(Value::Str(text[start..].to_owned()));
    }
    lines
}

fn whitespace(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\x1c'..='\x1f')
}

pub(super) fn split(text: &str, args: CallArgs) -> Result<Value, String> {
    let mut positional = args.positional.into_iter();
    let mut separator = positional.next();
    let mut limit = positional.next();
    if positional.next().is_some() {
        return Err("split expects at most two arguments".into());
    }
    for (name, value) in args.named {
        let slot = match name.as_str() {
            "sep" => &mut separator,
            "maxsplit" => &mut limit,
            _ => return Err(format!("unknown named argument `{name}`")),
        };
        if slot.replace(value).is_some() {
            return Err(format!("duplicate argument `{name}`"));
        }
    }
    let max = match limit {
        Some(v) => {
            usize::try_from(v.integer_index("maxsplit must be an int")?).unwrap_or(usize::MAX)
        }
        None => usize::MAX,
    };
    let parts = match separator {
        Some(Value::Str(sep)) => {
            if sep.is_empty() {
                return Err("split requires a nonempty separator".into());
            }
            text.splitn(max.saturating_add(1), &sep)
                .map(|s| Value::Str(s.to_owned()))
                .collect()
        }
        None | Some(Value::Unit) => {
            // A limited whitespace split preserves the untouched tail, including
            // its trailing spaces. maxsplit=0 only removes leading whitespace.
            let mut tail = text.trim_start_matches(whitespace);
            let mut parts = Vec::new();
            while parts.len() < max
                && let Some(end) = tail.find(whitespace)
            {
                parts.push(Value::Str(tail[..end].to_owned()));
                tail = tail[end..].trim_start_matches(whitespace);
            }
            if !tail.is_empty() {
                parts.push(Value::Str(tail.to_owned()));
            }
            parts
        }
        Some(other) => return Err(format!("split: expected str or (), found {}", other.kind())),
    };
    Ok(Value::Array(Rc::new(RefCell::new(parts))))
}

impl Session {
    pub(super) fn join_text(
        &self,
        separator: &str,
        parts: Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        // Pull a generator once, without materializing the source. Avoid
        // retaining a borrow across host iterator or string conversion code.
        let mut text = String::new();
        let mut count = 0usize;
        let mut append = |item: &Value| {
            let Value::Str(word) = item else {
                return Err(s.error(
                    span,
                    format!("join: expected str at index {count}, found {}", item.kind()),
                ));
            };
            if count > 0 {
                text.push_str(separator);
            }
            text.push_str(word);
            count += 1;
            Ok(())
        };
        match parts {
            Value::Array(array) => {
                for item in array.borrow().iter() {
                    append(item)?;
                }
            }
            Value::Tuple(items) => {
                for item in &items {
                    append(item)?;
                }
            }
            Value::Str(value) => {
                for (i, ch) in value.chars().enumerate() {
                    if i > 0 {
                        text.push_str(separator);
                    }
                    text.push(ch);
                }
            }
            source => {
                let iter = self.iterate(source, s, span)?;
                while let Some(item) = self.pull(&iter, s, span)? {
                    append(&item)?;
                }
            }
        }
        Ok(Value::Str(text))
    }
}
