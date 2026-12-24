//! Native interpolation. Opaque host objects use the backend's own protocol.
use super::Value;
use u_syntax::format_spec::{self, Alignment, FormatSpec, Kind};

pub(super) fn render(value: &Value, spec: &str) -> Result<String, String> {
    if spec.is_empty() {
        return Ok(value.to_string());
    }
    let kind = match value {
        Value::Int(_) => Kind::Int,
        Value::Float(_) => Kind::Float,
        Value::Str(_) => Kind::Str,
        _ => Kind::Display,
    };
    let spec = format_spec::parse(kind, spec)?;
    let (negative, prefix, mut body) = match value {
        Value::Str(text) => {
            let text = match spec.precision {
                Some(n) => text.chars().take(n).collect(),
                None => text.clone(),
            };
            return Ok(pad(&spec, "", &text));
        }
        Value::Int(n)
            if matches!(
                spec.presentation,
                Some('e' | 'E' | 'f' | 'F' | 'g' | 'G' | '%')
            ) =>
        {
            (*n < 0, "", float(n.unsigned_abs() as f64, &spec))
        }
        Value::Int(n) => {
            let magnitude = n.unsigned_abs();
            let (prefix, digits) = match spec.presentation {
                Some('b') => ("0b", format!("{magnitude:b}")),
                Some('o') => ("0o", format!("{magnitude:o}")),
                Some('x') => ("0x", format!("{magnitude:x}")),
                Some('X') => ("0X", format!("{magnitude:X}")),
                _ => ("", magnitude.to_string()),
            };
            (*n < 0, if spec.alternate { prefix } else { "" }, digits)
        }
        Value::Float(n) => (
            n.is_sign_negative() && !n.is_nan(),
            "",
            float(n.abs(), &spec),
        ),
        _ => return Err("expected a native int, float or str".into()),
    };
    let sign = if negative {
        "-"
    } else {
        match spec.sign {
            Some('+') => "+",
            Some(' ') => " ",
            _ => "",
        }
    };
    let head = format!("{sign}{prefix}");
    if let Some(separator) = spec.grouping {
        body = group(&spec, &body, head.len(), separator);
    }
    Ok(pad(&spec, &head, &body))
}

fn float(mut value: f64, spec: &FormatSpec) -> String {
    let precision = spec.precision.unwrap_or(6);
    let code = spec.presentation;
    if code == Some('%') {
        value *= 100.0;
    }
    let mut body = if value.is_nan() {
        "nan".to_owned()
    } else if value.is_infinite() {
        "inf".to_owned()
    } else if matches!(code, Some('f' | 'F' | '%')) {
        let mut fixed = format!("{value:.precision$}");
        if precision == 0 && spec.alternate {
            fixed.push('.');
        }
        fixed
    } else {
        notation(value, spec)
    };
    if matches!(code, Some('E' | 'F' | 'G')) {
        body.make_ascii_uppercase();
    }
    if code == Some('%') {
        body.push('%');
    }
    body
}

/// Round to the requested significant digits before choosing fixed or
/// exponential notation. A carry at the precision boundary can change the
/// exponent (for example, 999.99 with three significant digits).
fn notation(value: f64, spec: &FormatSpec) -> String {
    let implicit = spec.presentation.is_none();
    let general = matches!(spec.presentation, Some('g' | 'G') | None);
    let precision = spec.precision.unwrap_or(6);
    let places = if general {
        precision.saturating_sub(1)
    } else {
        precision
    };
    let raw = if implicit && spec.precision.is_none() {
        format!("{value:?}")
    } else {
        format!("{value:.places$e}")
    };
    let Some((mantissa, exponent)) = raw.split_once('e') else {
        return raw;
    };
    let exponent = exponent.parse::<i32>().expect("finite f64 exponent");
    let fixed = general
        && !(implicit && spec.precision.is_none())
        && (-4..places as i32 + i32::from(!implicit)).contains(&exponent);
    let mut text = if fixed {
        let fraction = (places as i32 - exponent) as usize;
        format!("{value:.fraction$}")
    } else {
        mantissa.to_owned()
    };
    if spec.alternate {
        if !text.contains('.') {
            text.push('.');
        }
    } else if general && text.contains('.') {
        text.truncate(text.trim_end_matches('0').trim_end_matches('.').len());
    }
    if !fixed {
        // Rust omits the positive sign and leading zero in small exponents.
        text.push_str(&format!("e{exponent:+03}"));
    } else if implicit && !text.contains('.') {
        text.push_str(".0");
    }
    text
}

fn group(spec: &FormatSpec, body: &str, head: usize, separator: char) -> String {
    let radix = matches!(spec.presentation, Some('b' | 'o' | 'x' | 'X'));
    let group = if radix { 4 } else { 3 };
    let end = if radix {
        body.len()
    } else {
        body.bytes().take_while(u8::is_ascii_digit).count()
    };
    if end == 0 {
        return body.to_owned();
    }
    let (digits, suffix) = body.split_at(end);
    // With sign-aware zero padding, leading zeros are grouped too. Include
    // separators in the minimum width without allocating a wide trial string.
    let len = if spec.alignment == Alignment::AfterSign && spec.fill == '0' {
        let width = spec.width.saturating_sub(head + suffix.len());
        end.max(width - width.saturating_sub(1) / (group + 1))
    } else {
        end
    };
    let mut text = String::new();
    for (i, digit) in std::iter::repeat_n('0', len - end)
        .chain(digits.chars())
        .enumerate()
    {
        if i > 0 && (len - i).is_multiple_of(group) {
            text.push(separator);
        }
        text.push(digit);
    }
    text.push_str(suffix);
    text
}

fn pad(spec: &FormatSpec, head: &str, body: &str) -> String {
    let remaining = spec.width.saturating_sub(head.len() + body.chars().count());
    let (left, internal, right) = match spec.alignment {
        Alignment::Left => (0, 0, remaining),
        Alignment::Right => (remaining, 0, 0),
        Alignment::Center => (remaining / 2, 0, remaining - remaining / 2),
        Alignment::AfterSign => (0, remaining, 0),
    };
    let mut out = String::with_capacity(head.len() + body.len() + remaining * spec.fill.len_utf8());
    out.extend(std::iter::repeat_n(spec.fill, left));
    out.push_str(head);
    out.extend(std::iter::repeat_n(spec.fill, internal));
    out.push_str(body);
    out.extend(std::iter::repeat_n(spec.fill, right));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CPython 3.13 format(value, spec) snapshots keep the native tests
    /// independent of a Python installation.
    #[test]
    fn native_formats_match_cpython_examples() {
        use Value::*;
        for (value, spec, expected) in [
            (Float(0.125), ".4f", "0.1250"),
            (Float(0.925), ".2%", "92.50%"),
            (Int(-43), "05d", "-0043"),
            (Int(-43), "0>5d", "00-43"),
            (Int(42), "+08d", "+0000042"),
            (Int(42), "#b", "0b101010"),
            (Int(-42), "#o", "-0o52"),
            (Int(419), "#010X", "0X000001A3"),
            (Int(1_234_567), ",d", "1,234,567"),
            (Int(65535), "#014_b", "0b1111_1111_1111_1111"),
            (Float(0.0), "+#.0E", "+0.E+00"),
            (Float(1.23456), "0=+12,.2f", "+0,000,001.23"),
            (Float(9.9999), ".2e", "1.00e+01"),
            (Float(2e-7), ".3E", "2.000E-07"),
            (Float(0.0), ".0%", "0%"),
            (Float(999.99), ".3g", "1e+03"),
            (Float(0.0001), ".3g", "0.0001"),
            (Float(0.00001), "#.3G", "1.00E-05"),
            (Float(0.0), ".0g", "0"),
            (Float(12.0), ".3", "12.0"),
            (Float(1200.0), ".4", "1.2e+03"),
            (Float(1e-7), "#>8", "###1e-07"),
            (Int(1200), "#.4g", "1200."),
            (Float(-0.0), "+.1f", "-0.0"),
            (Float(0.005), ".2f", "0.01"),
            (Float(2.5), ".0f", "2"),
            (Float(3.5), ".0f", "4"),
            (Str("é🐈b".into()), "🦁^8.2s", "🦁🦁🦁é🐈🦁🦁🦁"),
            (Str("train".into()), "<10", "train     "),
            (Int(i64::MIN), "#x", "-0x8000000000000000"),
            (Int(i64::MIN), "d", "-9223372036854775808"),
            (Int(i64::MAX), "_d", "9_223_372_036_854_775_807"),
        ] {
            assert_eq!(render(&value, spec).unwrap(), expected, "{value} {spec}");
        }
    }

    #[test]
    fn native_boundaries_and_display() {
        assert_eq!(render(&Value::Bool(true), "").unwrap(), "true");
        assert_eq!(render(&Value::Unit, "").unwrap(), "()");
        assert_eq!(render(&Value::Float(2.0), "").unwrap(), "2");
        assert_eq!(render(&Value::Float(f64::NAN), ".2F").unwrap(), "NAN");
        assert_eq!(
            render(&Value::Float(f64::INFINITY), "+.1%").unwrap(),
            "+inf%"
        );
        assert_eq!(
            render(&Value::Float(f64::MAX), "🐈>4096.256f")
                .unwrap()
                .chars()
                .count(),
            4096
        );
        assert!(render(&Value::Float(1.0), "100000f").is_err());
        assert!(render(&Value::Bool(true), "04d").is_err());
    }
}
