//! Interpolations switch between literal text and the ordinary U lexer.
//! Each open field stores the enclosing string's own delimiter and mode.
use super::{RawToken, Span, Token, TokenKind as K, strings::Literal};
use logos::Lexer;

#[derive(Default)]
pub(super) struct Fields {
    stack: Vec<Field>,
}

struct Field {
    start: usize,
    depth: usize,
    literal: Literal,
}

impl Fields {
    pub(super) fn active(&self) -> bool {
        !self.stack.is_empty()
    }

    /// Recognize field delimiters at depth zero. A colon in a dictionary,
    /// subscript or labeled call is ordinary. Resume literal scanning only
    /// after the field closes.
    pub(super) fn token(
        &mut self,
        lexer: &mut Lexer<'_, RawToken>,
        kind: &mut K,
        span: &mut Span,
    ) -> Option<Literal> {
        let field = self.stack.last_mut()?;
        match kind {
            K::LBrace | K::LParen | K::LBracket => field.depth += 1,
            K::RBrace if field.depth == 0 => {
                *kind = K::FStringClose;
                return self.stack.pop().map(|f| f.literal);
            }
            K::RBrace | K::RParen | K::RBracket => field.depth = field.depth.saturating_sub(1),
            K::Eq
                if field.depth == 0
                    && lexer
                        .remainder()
                        .trim_start_matches([' ', '\t'])
                        .starts_with(['}', ':']) =>
            {
                *kind = K::FStringDebug;
            }
            K::Colon if field.depth == 0 => {
                let tail = lexer.remainder();
                // Type::item is part of the expression. Keep both colons as
                // tokens and still allow a colon as an alignment fill.
                if lexer.source()[..span.start].ends_with(':')
                    || tail.strip_prefix(':').is_some_and(|rest| {
                        rest.trim_start()
                            .starts_with(|c: char| c == '_' || c.is_alphabetic())
                    })
                {
                    return None;
                }
                let stop = field.literal.format_end(tail);
                *kind = match tail.as_bytes().get(stop) {
                    Some(b'}') => K::FStringFormat(tail[..stop].to_owned()),
                    Some(b'{') => K::Invalid("nested replacement fields are not supported".into()),
                    _ => K::Invalid("unterminated interpolation field".into()),
                };
                lexer.bump(stop);
                span.end += stop;
            }
            _ => {}
        }
        None
    }

    pub(super) fn text(
        &mut self,
        lexer: &mut Lexer<'_, RawToken>,
        tokens: &mut Vec<Token>,
        literal: Literal,
    ) -> Result<(), Token> {
        let start = lexer.span().end;
        let part = literal.segment(lexer)?;
        if part.end > start {
            tokens.push(Token {
                kind: K::FStringText(part.value),
                span: start..part.end,
            });
        }
        let kind = if part.field {
            self.stack.push(Field {
                start: part.end,
                depth: 0,
                literal,
            });
            K::FStringOpen
        } else {
            K::FStringEnd
        };
        tokens.push(Token {
            kind,
            span: part.end..lexer.span().end,
        });
        Ok(())
    }

    pub(super) fn incomplete(self, end: usize) -> Option<Token> {
        let field = self.stack.last()?;
        Some(Token {
            kind: K::Invalid("unterminated interpolation field".into()),
            span: field.start..end,
        })
    }
}
