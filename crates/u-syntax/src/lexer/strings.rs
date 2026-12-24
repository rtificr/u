//! String openers are regular tokens. Walk their bodies iteratively so
//! long runs of escapes never consume a proportional amount of stack.
use super::{RawToken, Token, TokenKind};
use logos::Lexer;
use std::{iter::Peekable, str::CharIndices};

#[derive(Clone, Copy)]
pub(super) struct Literal {
    opening: usize,
    delimiter: &'static str,
    raw: bool,
    pub(super) formatted: bool,
}

/// A plain string has a single segment. Formatted text ends at each
/// unescaped opening brace and resumes after the corresponding field.
pub(super) struct Segment {
    pub(super) value: String,
    pub(super) end: usize,
    pub(super) field: bool,
}

impl Literal {
    pub(super) fn open(lexer: &mut Lexer<'_, RawToken>) -> Self {
        let opener = lexer.slice();
        let (prefix, mark) = opener.split_at(opener.len() - 1);
        let delimiter = match mark {
            "'" if lexer.remainder().starts_with("''") => "'''",
            "\"" if lexer.remainder().starts_with("\"\"") => "\"\"\"",
            "'" => "'",
            _ => "\"",
        };
        lexer.bump(delimiter.len() - 1);
        Self {
            opening: lexer.span().start,
            delimiter,
            raw: prefix.contains(['r', 'R']),
            formatted: prefix.contains(['f', 'F']),
        }
    }

    /// Raw strings keep both characters. Skip only a paired backslash
    /// or one matching quote. In particular, a backslash never hides a
    /// brace in a raw formatted string.
    fn raw_backslash(self, chars: &mut Peekable<CharIndices<'_>>) {
        chars.next_if(|&(_, c)| c == '\\' || self.delimiter.starts_with(c));
    }

    pub(super) fn segment(self, lexer: &mut Lexer<'_, RawToken>) -> Result<Segment, Token> {
        let start = lexer.span().end;
        let text = lexer.remainder();
        let mut chars = text.char_indices().peekable();
        let mut value = String::new();
        let mut copied = 0;
        let mut invalid = None;
        while let Some((at, c)) = chars.next() {
            let field = match c {
                '\\' if self.raw => {
                    self.raw_backslash(&mut chars);
                    continue;
                }
                '\\' => {
                    let Some((_, next)) = chars.next() else { break };
                    // A physical newline is allowed, a continuation is not.
                    if !self.formatted && next == '\n' {
                        break;
                    }
                    // Once a plain escape failed, only the location of
                    // the closing delimiter still matters for recovery.
                    if invalid.is_some() {
                        continue;
                    }
                    if let Some(decoded) = escape(next) {
                        value.push_str(&text[copied..at]);
                        value.push(decoded);
                        copied = at + 1 + next.len_utf8();
                    } else {
                        let error = Token {
                            kind: TokenKind::Invalid("invalid string escape".into()),
                            span: start + at..start + at + 1 + next.len_utf8(),
                        };
                        if self.formatted {
                            return Err(error);
                        }
                        // For a plain string recover past a known closing
                        // delimiter. An unterminated literal owns the rest
                        // of the input, including apparent code after it.
                        invalid = Some(error);
                    }
                    continue;
                }
                '{' | '}' if self.formatted => {
                    if chars.next_if(|&(_, other)| c == other).is_some() {
                        value.push_str(&text[copied..at]);
                        value.push(c);
                        copied = at + 2;
                        continue;
                    }
                    if c == '}' {
                        return Err(Token {
                            kind: TokenKind::Invalid(
                                "single closing brace in formatted string".into(),
                            ),
                            span: start + at..start + at + 1,
                        });
                    }
                    true
                }
                '\'' | '"' if text[at..].starts_with(self.delimiter) => false,
                _ => continue,
            };
            lexer.bump(at + if field { 1 } else { self.delimiter.len() });
            if let Some(error) = invalid {
                return Err(error);
            }
            // Copy intact UTF-8 slices, including CR, LF and CRLF.
            value.push_str(&text[copied..at]);
            return Ok(Segment {
                value,
                end: start + at,
                field,
            });
        }
        lexer.bump(text.len());
        let message = if self.formatted {
            "unterminated formatted string"
        } else {
            "unterminated string"
        };
        Err(Token {
            kind: TokenKind::Invalid(message.into()),
            span: self.opening..start + text.len(),
        })
    }

    /// A format spec is a single-line source slice. Only the enclosing
    /// delimiter can close the string, so other quotes can serve as fills.
    pub(super) fn format_end(self, text: &str) -> usize {
        let mut chars = text.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            match c {
                '{' | '}' | '\n' | '\r' => return at,
                '\'' | '"' if text[at..].starts_with(self.delimiter) => return at,
                '\\' if self.raw => self.raw_backslash(&mut chars),
                _ => {}
            }
        }
        text.len()
    }
}

fn escape(c: char) -> Option<char> {
    Some(match c {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        '"' | '\'' | '\\' => c,
        '0' => '\0',
        _ => return None,
    })
}
