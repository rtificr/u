//! The bounded native format grammar shared by analysis and execution.
//! Host format strings bypass this parser and retain the host's syntax.
use std::{iter::Peekable, str::Chars};

pub const MAX_WIDTH: usize = 4096;
pub const MAX_PRECISION: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Str,
    Display,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    Left,
    Right,
    Center,
    AfterSign,
}

impl Alignment {
    fn from_char(ch: char) -> Option<Self> {
        match ch {
            '<' => Some(Self::Left),
            '>' => Some(Self::Right),
            '^' => Some(Self::Center),
            '=' => Some(Self::AfterSign),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatSpec {
    pub alignment: Alignment,
    pub fill: char,
    pub sign: Option<char>,
    pub alternate: bool,
    pub width: usize,
    pub grouping: Option<char>,
    pub precision: Option<usize>,
    pub presentation: Option<char>,
}

fn number(
    chars: &mut Peekable<Chars<'_>>,
    name: &str,
    limit: usize,
) -> Result<Option<usize>, String> {
    let mut value = None;
    while let Some(digit) = chars.peek().and_then(|ch| ch.to_digit(10)) {
        // The previous value was at most limit, so this cannot overflow.
        let next = value.unwrap_or(0) * 10 + digit as usize;
        if next > limit {
            return Err(format!("format {name} exceeds the limit of {limit}"));
        }
        chars.next();
        value = Some(next);
    }
    Ok(value)
}

/// Parse a native specification after the colon. Width and precision are
/// bounded before the renderer can use them as allocation sizes.
pub fn parse(kind: Kind, text: &str) -> Result<FormatSpec, String> {
    if kind == Kind::Display && !text.is_empty() {
        return Err("only an empty format is supported for this value".into());
    }
    let mut chars = text.chars().peekable();
    let mut fill = None;
    let mut alignment = None;
    if let Some(first) = chars.peek().copied() {
        if let Some(second) = chars.clone().nth(1).and_then(Alignment::from_char) {
            fill = chars.next();
            chars.next();
            alignment = Some(second);
        } else if let Some(align) = Alignment::from_char(first) {
            chars.next();
            alignment = Some(align);
        }
    }
    let sign = chars.next_if(|ch| matches!(ch, '+' | '-' | ' '));
    let alternate = chars.next_if_eq(&'#').is_some();
    let zero = chars.next_if_eq(&'0').is_some();
    let width = number(&mut chars, "width", MAX_WIDTH)?.unwrap_or(0);
    let grouping = chars.next_if(|ch| matches!(ch, ',' | '_'));
    let precision = if chars.next_if_eq(&'.').is_some() {
        Some(
            number(&mut chars, "precision", MAX_PRECISION)?
                .ok_or("format precision requires digits after the decimal point")?,
        )
    } else {
        None
    };
    let presentation = chars.next();
    if chars.next().is_some() {
        return Err("invalid native format specification".into());
    }
    let alignment = alignment.unwrap_or(if kind == Kind::Str {
        Alignment::Left
    } else if zero {
        Alignment::AfterSign
    } else {
        Alignment::Right
    });
    if kind == Kind::Str
        && (sign.is_some() || alternate || grouping.is_some() || alignment == Alignment::AfterSign)
    {
        return Err("numeric format flags cannot be used with str".into());
    }
    match presentation {
        None if kind == Kind::Int && precision.is_some() => {
            return Err("integer format does not accept precision".into());
        }
        None => {}
        Some('s') if kind == Kind::Str => {}
        Some('d' | 'b' | 'o' | 'x' | 'X') if kind == Kind::Int => {
            if precision.is_some() {
                return Err("integer format does not accept precision".into());
            }
            if grouping == Some(',') && presentation != Some('d') {
                return Err("nondecimal integer formats require '_' for grouping".into());
            }
        }
        Some('f' | 'F' | 'e' | 'E' | 'g' | 'G' | '%')
            if matches!(kind, Kind::Int | Kind::Float) => {}
        Some(code) => {
            let name = match kind {
                Kind::Int => "int",
                Kind::Float => "float",
                Kind::Str => "str",
                Kind::Display => "this value",
            };
            return Err(format!("unsupported format code '{code}' for {name}"));
        }
    }
    Ok(FormatSpec {
        alignment,
        fill: fill.unwrap_or(if zero { '0' } else { ' ' }),
        sign,
        alternate,
        width,
        grouping,
        precision,
        presentation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_unicode_fill_explicit_alignment_and_sign_padding() {
        let centered = parse(Kind::Str, "🦀^9.3s").unwrap();
        assert_eq!(
            (
                centered.fill,
                centered.alignment,
                centered.width,
                centered.precision
            ),
            ('🦀', Alignment::Center, 9, Some(3))
        );
        let binary = parse(Kind::Int, "+#014_b").unwrap();
        assert_eq!(binary.alignment, Alignment::AfterSign);
        assert_eq!(binary.sign, Some('+'));
        assert!(binary.alternate);
        assert_eq!(binary.grouping, Some('_'));
        assert_eq!(
            parse(Kind::Int, "0>5d").unwrap().alignment,
            Alignment::Right
        );
    }

    #[test]
    fn rejects_oversized_or_incompatible_formats_before_rendering() {
        assert!(parse(Kind::Float, "4096.256f").is_ok());
        for (kind, spec) in [
            (Kind::Float, "4097.0f"),
            (Kind::Int, "9999999999999999999999d"),
            (Kind::Float, ".257f"),
            (Kind::Float, ".999999999999999999999f"),
            (Kind::Int, ".3d"),
            (Kind::Float, "04d"),
            (Kind::Str, "+4s"),
            (Kind::Str, "=6"),
            (Kind::Int, ",x"),
            (Kind::Int, ".f"),
            (Kind::Float, "f!"),
            (Kind::Display, "s"),
            (Kind::Str, ".2%"),
        ] {
            assert!(parse(kind, spec).is_err(), "{kind:?} {spec}");
        }
    }
}
