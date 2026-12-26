//! Explicit conversions. Annotations use contract::coerce_in and must
//! never invoke these opt-in, potentially effectful host protocols.
use super::*;

fn integer_text(text: &str, base: i64) -> Result<i64, String> {
    const INVALID: &str = "invalid integer literal for int";
    if base != 0 && !(2..=36).contains(&base) {
        return Err("int base must be 0 or between 2 and 36".into());
    }
    let text = text.trim();
    let negative = text.starts_with('-');
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let prefix = match digits.as_bytes() {
        [b'0', b'b' | b'B', ..] => Some(2),
        [b'0', b'o' | b'O', ..] => Some(8),
        [b'0', b'x' | b'X', ..] => Some(16),
        _ => None,
    };
    let (digits, radix, only_zero) = match prefix {
        Some(radix) if base == 0 || base == radix => {
            let tail = &digits[2..];
            (tail.strip_prefix('_').unwrap_or(tail), radix, false)
        }
        _ if base == 0 => (digits, 10, digits.starts_with('0')),
        _ => (digits, base, false),
    };
    // Accumulate with the requested sign to represent i64::MIN directly.
    let mut value = 0i64;
    let mut after_digit = false;
    for c in digits.chars() {
        if after_digit && c == '_' {
            after_digit = false;
            continue;
        }
        let digit = i64::from(c.to_digit(radix as u32).ok_or(INVALID)?);
        if only_zero && digit != 0 {
            return Err(INVALID.into());
        }
        value = value
            .checked_mul(radix)
            .and_then(|n| {
                if negative {
                    n.checked_sub(digit)
                } else {
                    n.checked_add(digit)
                }
            })
            .ok_or("int conversion exceeds the signed 64-bit range")?;
        after_digit = true;
    }
    after_digit.then_some(value).ok_or_else(|| INVALID.into())
}

fn float_text(text: &str) -> Result<f64, String> {
    const INVALID: &str = "invalid floating-point literal for float";
    let text = text.trim();
    let parse = |s: &str| s.parse::<f64>().map_err(|_| INVALID.to_owned());
    if !text.contains('_') {
        return parse(text);
    }
    let bytes = text.as_bytes();
    for (i, c) in bytes.iter().enumerate() {
        if *c == b'_'
            && (i == 0
                || !bytes[i - 1].is_ascii_digit()
                || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            return Err(INVALID.into());
        }
    }
    parse(&text.replace('_', ""))
}

fn integer(mut args: CallArgs) -> Result<i64, String> {
    let named = args.named.shift_remove("base");
    if !args.named.is_empty() {
        return Err("int accepts only base as a named argument".into());
    }
    let (value, base) = match (args.positional.as_slice(), named.as_ref()) {
        ([], None) => return Ok(0),
        ([value], base) => (value, base),
        ([value, base], None) => (value, Some(base)),
        ([_, _], Some(_)) => return Err("duplicate argument `base`".into()),
        _ => return Err("int expects a value and optional base, or no arguments".into()),
    };
    let base = base
        .map(|v| v.integer_index("int base must be an integer"))
        .transpose()?;
    match value {
        Value::Str(text) => integer_text(text, base.unwrap_or(10)),
        Value::Foreign(object) => object.explicit_int(base),
        _ if base.is_some() => Err("int with an explicit base expects a string".into()),
        Value::Int(i) => Ok(*i),
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Float(f) => {
            // i64::MAX rounds up when converted to f64. Use an exclusive
            // upper bound, including when checking infinities and NaNs.
            if (i64::MIN as f64..-(i64::MIN as f64)).contains(f) {
                Ok(f.trunc() as i64)
            } else {
                Err("int conversion requires a finite value in the signed 64-bit range".into())
            }
        }
        _ => Err(format!("cannot convert {} to int", value.kind())),
    }
}

/// Explicit bool conversion, also used when selecting stream elements.
pub(super) fn boolean(value: &Value) -> Result<bool, String> {
    match value {
        Value::Array(a) => Ok(!a.borrow().is_empty()),
        Value::View(view) => {
            view.check()?;
            Ok(view.len() != 0)
        }
        Value::Tuple(t) => Ok(!t.is_empty()),
        Value::Dict(d) => Ok(!d.borrow().is_empty()),
        value => value.truthy(),
    }
}

pub(super) fn convert(kind: Builtin, args: CallArgs) -> Result<Value, String> {
    if kind == Builtin::Int {
        return integer(args).map(Value::Int);
    }
    if let Some(name) = args.named.keys().next() {
        return Err(format!(
            "unexpected named argument `{name}` in positional conversion"
        ));
    }
    let mut args = args.positional.into_iter();
    let value = args.next();
    if args.next().is_some() {
        return Err(match kind {
            Builtin::Str => "str expects zero or one argument",
            Builtin::Bool => "bool expects zero or one argument",
            Builtin::Float => "float expects zero or one argument",
            _ => "abs expects one argument",
        }
        .into());
    }
    Ok(match kind {
        Builtin::Float => Value::Float(match value {
            None => 0.0,
            Some(Value::Float(f)) => f,
            Some(Value::Int(i)) => i as f64,
            Some(Value::Bool(b)) => f64::from(b),
            Some(Value::Str(text)) => float_text(&text)?,
            Some(Value::Foreign(object)) => object.explicit_float()?,
            Some(value) => return Err(format!("cannot convert {} to float", value.kind())),
        }),
        Builtin::Bool => Value::Bool(match value {
            None => false,
            Some(value) => boolean(&value)?,
        }),
        Builtin::Str => Value::Str(match value {
            None => String::new(),
            Some(Value::Str(text)) => text,
            Some(Value::Foreign(object)) => object.explicit_str()?,
            Some(value) => value.to_string(),
        }),
        Builtin::Abs => match value {
            Some(Value::Int(n)) => Value::Int(n.checked_abs().ok_or("integer overflow in abs")?),
            Some(Value::Float(x)) => Value::Float(x.abs()),
            Some(Value::Foreign(object)) => object.absolute()?,
            Some(value) => return Err(format!("abs is not defined for {}", value.kind())),
            None => return Err("abs expects one argument".into()),
        },
        _ => unreachable!("conversion intrinsic"),
    })
}
