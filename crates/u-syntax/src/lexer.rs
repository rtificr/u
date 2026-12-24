mod formatted;
mod strings;
use crate::Span;
use logos::Logos;
use miette::{Diagnostic, NamedSource, SourceSpan};
use thiserror::Error;

#[derive(Logos, Debug, Clone, PartialEq)]
enum RawToken {
    #[regex(r#"([rR][fF]?|[fF][rR]?)?["']"#)]
    Quote,
    #[token("let")]
    Let,
    #[token("const")]
    Const,
    #[token("fn")]
    Fn,
    #[token("class")]
    Class,
    #[token("mod")]
    Mod,
    #[token("module")]
    Module,
    #[token("extern")]
    Extern,
    #[token("enum")]
    Enum,
    #[token("interface")]
    Interface,
    #[token("impl")]
    Impl,
    #[token("for")]
    For,
    #[token("in")]
    In,
    #[token("match")]
    Match,
    #[token("use")]
    Use,
    #[token("pub")]
    Pub,
    #[token("as")]
    As,
    #[token("if")]
    If,
    #[token("else")]
    Else,
    #[token("while")]
    While,
    #[token("break")]
    Break,
    #[token("continue")]
    Continue,
    #[token("with")]
    With,
    #[token("try")]
    Try,
    #[token("except")]
    Except,
    #[token("finally")]
    Finally,
    #[token("raise")]
    Raise,
    #[token("+=")]
    PlusEq,
    #[token("-=")]
    MinusEq,
    #[token("*=")]
    StarEq,
    #[token("//")]
    FloorDiv,
    #[token("//=")]
    FloorDivEq,
    #[token("&=")]
    AmpEq,
    #[token("|=")]
    PipeEq,
    #[token("^")]
    Caret,
    #[token("^=")]
    CaretEq,
    #[token("~")]
    Tilde,
    #[token("/=")]
    SlashEq,
    #[token("%=")]
    PercentEq,
    #[token("@=")]
    AtEq,
    #[token("**=")]
    PowerEq,
    #[token("return")]
    Return,
    #[token("true")]
    True,
    #[token("false")]
    False,
    #[regex(r"[A-Za-z_][A-Za-z0-9_]*")]
    Ident,
    #[regex(r"[0-9]")]
    Decimal,
    #[token("->")]
    Arrow,
    #[token("++")]
    PlusPlus,
    #[token("--")]
    MinusMinus,
    #[token("==")]
    EqEq,
    #[token("!=")]
    NotEq,
    #[token("<=")]
    LessEq,
    #[token(">=")]
    GreaterEq,
    #[token("&&")]
    AndAnd,
    #[token("||")]
    OrOr,
    #[token("|")]
    Pipe,
    #[token("=")]
    Eq,
    #[token("+")]
    Plus,
    #[token("-")]
    Minus,
    #[token("**")]
    Power,
    #[token("*")]
    Star,
    #[token("/")]
    Slash,
    #[token("%")]
    Percent,
    #[token("!")]
    Bang,
    #[token("&")]
    Amp,
    #[token("<")]
    Less,
    #[token(">")]
    Greater,
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,
    #[token(".")]
    Dot,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token(":")]
    Colon,
    #[token(",")]
    Comma,
    #[token(";")]
    Semi,
    #[token("@")]
    At,
    #[regex(r"#[^\n]*|[ \t\r\f]+", logos::skip)]
    #[token("\n")]
    Newline,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Let,
    Const,
    Fn,
    Class,
    Mod,
    Module,
    Extern,
    Enum,
    Interface,
    Impl,
    For,
    In,
    Match,
    Use,
    Pub,
    As,
    If,
    Else,
    While,
    Break,
    Continue,
    With,
    Try,
    Except,
    Finally,
    Raise,
    PlusEq,
    MinusEq,
    StarEq,
    FloorDiv,
    FloorDivEq,
    AmpEq,
    PipeEq,
    Caret,
    CaretEq,
    Tilde,
    SlashEq,
    PercentEq,
    AtEq,
    PowerEq,
    Return,
    True,
    False,
    Ident(String),
    Int(i64),
    /// Magnitude of i64::MIN, legal only following unary minus.
    MinMagnitude,
    Float(f64),
    Str(String),
    FStringStart,
    FStringText(String),
    FStringOpen,
    FStringDebug,
    FStringFormat(String),
    FStringClose,
    FStringEnd,
    Arrow,
    PlusPlus,
    MinusMinus,
    EqEq,
    NotEq,
    LessEq,
    GreaterEq,
    AndAnd,
    OrOr,
    Pipe,
    Eq,
    Plus,
    Minus,
    Star,
    Power,
    Slash,
    Percent,
    Bang,
    Amp,
    Less,
    Greater,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    LBrace,
    RBrace,
    Colon,
    Comma,
    Semi,
    At,
    Newline,
    /// Editor-only marker. Strict lexing returns a LexError instead.
    Invalid(String),
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Debug, Error, Diagnostic)]
#[error("{message}")]
#[diagnostic(code(u::lex::invalid_token))]
pub struct LexError {
    pub message: String,
    #[source_code]
    pub src: NamedSource<String>,
    #[label]
    pub span: SourceSpan,
}

pub fn lex(source_name: impl Into<String>, text: &str) -> Result<Vec<Token>, LexError> {
    let source_name = source_name.into();
    let tokens = scan(text, false);
    if let Some(Token {
        kind: TokenKind::Invalid(message),
        span,
    }) = tokens.last()
    {
        return Err(LexError {
            message: message.clone(),
            src: NamedSource::new(source_name, text.into()),
            span: (span.start, span.len()).into(),
        });
    }
    Ok(tokens)
}

/// Editor and REPL tokenization. Includes invalid markers and a terminal
/// EOF. A field with an ambiguous end never exposes literal text as code.
pub fn lex_recovering(text: &str) -> Vec<Token> {
    scan(text, true)
}

pub(super) fn scan(text: &str, recover: bool) -> Vec<Token> {
    let mut lexer = RawToken::lexer(text);
    let mut fields = formatted::Fields::default();
    let mut tokens: Vec<Token> = Vec::new();
    while let Some(item) = lexer.next() {
        let mut span = lexer.span();
        let slice = &text[span.clone()];
        let mut literal = None;
        let mut kind = match item {
            Err(()) => TokenKind::Invalid("invalid token".into()),
            Ok(raw) => match raw {
                RawToken::Quote => {
                    let opener = strings::Literal::open(&mut lexer);
                    if opener.formatted {
                        literal = Some(opener);
                        span.end = lexer.span().end;
                        TokenKind::FStringStart
                    } else {
                        match opener.segment(&mut lexer) {
                            Ok(part) => {
                                span.end = lexer.span().end;
                                TokenKind::Str(part.value)
                            }
                            Err(token) => {
                                span = token.span;
                                token.kind
                            }
                        }
                    }
                }
                RawToken::Let => TokenKind::Let,
                RawToken::Const => TokenKind::Const,
                RawToken::Fn => TokenKind::Fn,
                RawToken::Class => TokenKind::Class,
                RawToken::Mod => TokenKind::Mod,
                RawToken::Module => TokenKind::Module,
                RawToken::Extern => TokenKind::Extern,
                RawToken::Enum => TokenKind::Enum,
                RawToken::Interface => TokenKind::Interface,
                RawToken::Impl => TokenKind::Impl,
                RawToken::For => TokenKind::For,
                RawToken::In => TokenKind::In,
                RawToken::Match => TokenKind::Match,
                RawToken::Use => TokenKind::Use,
                RawToken::Pub => TokenKind::Pub,
                RawToken::As => TokenKind::As,
                RawToken::If => TokenKind::If,
                RawToken::Else => TokenKind::Else,
                RawToken::While => TokenKind::While,
                RawToken::Break => TokenKind::Break,
                RawToken::Continue => TokenKind::Continue,
                RawToken::With => TokenKind::With,
                RawToken::Try => TokenKind::Try,
                RawToken::Except => TokenKind::Except,
                RawToken::Finally => TokenKind::Finally,
                RawToken::Raise => TokenKind::Raise,
                RawToken::PlusEq => TokenKind::PlusEq,
                RawToken::MinusEq => TokenKind::MinusEq,
                RawToken::StarEq => TokenKind::StarEq,
                RawToken::FloorDiv => TokenKind::FloorDiv,
                RawToken::FloorDivEq => TokenKind::FloorDivEq,
                RawToken::AmpEq => TokenKind::AmpEq,
                RawToken::PipeEq => TokenKind::PipeEq,
                RawToken::Caret => TokenKind::Caret,
                RawToken::CaretEq => TokenKind::CaretEq,
                RawToken::Tilde => TokenKind::Tilde,
                RawToken::SlashEq => TokenKind::SlashEq,
                RawToken::PercentEq => TokenKind::PercentEq,
                RawToken::AtEq => TokenKind::AtEq,
                RawToken::PowerEq => TokenKind::PowerEq,
                RawToken::Return => TokenKind::Return,
                RawToken::True => TokenKind::True,
                RawToken::False => TokenKind::False,
                RawToken::Ident => TokenKind::Ident(slice.into()),
                RawToken::Decimal => {
                    // Probe punctuation before consuming it. An integer may
                    // be followed by a member, as in 5.add(2).
                    let preceded_by_minus =
                        matches!(tokens.last().map(|t| &t.kind), Some(TokenKind::Minus));
                    let (kind, len) = decimal(&text[span.start..], preceded_by_minus);
                    lexer.bump(len - 1);
                    span.end = span.start + len;
                    kind
                }
                RawToken::Arrow => TokenKind::Arrow,
                RawToken::PlusPlus => TokenKind::PlusPlus,
                RawToken::MinusMinus => TokenKind::MinusMinus,
                RawToken::EqEq => TokenKind::EqEq,
                RawToken::NotEq => TokenKind::NotEq,
                RawToken::LessEq => TokenKind::LessEq,
                RawToken::GreaterEq => TokenKind::GreaterEq,
                RawToken::AndAnd => TokenKind::AndAnd,
                RawToken::OrOr => TokenKind::OrOr,
                RawToken::Pipe => TokenKind::Pipe,
                RawToken::Eq => TokenKind::Eq,
                RawToken::Plus => TokenKind::Plus,
                RawToken::Minus => TokenKind::Minus,
                RawToken::Power => TokenKind::Power,
                RawToken::Star => TokenKind::Star,
                RawToken::Slash => TokenKind::Slash,
                RawToken::Percent => TokenKind::Percent,
                RawToken::Bang => TokenKind::Bang,
                RawToken::Amp => TokenKind::Amp,
                RawToken::Less => TokenKind::Less,
                RawToken::Greater => TokenKind::Greater,
                RawToken::LParen => TokenKind::LParen,
                RawToken::RParen => TokenKind::RParen,
                RawToken::LBracket => TokenKind::LBracket,
                RawToken::RBracket => TokenKind::RBracket,
                RawToken::Dot => TokenKind::Dot,
                RawToken::LBrace => TokenKind::LBrace,
                RawToken::RBrace => TokenKind::RBrace,
                RawToken::Colon => TokenKind::Colon,
                RawToken::Comma => TokenKind::Comma,
                RawToken::Semi => TokenKind::Semi,
                RawToken::At => TokenKind::At,
                RawToken::Newline => TokenKind::Newline,
            },
        };
        if fields.active() {
            literal = fields.token(&mut lexer, &mut kind, &mut span).or(literal);
        }
        let invalid = matches!(kind, TokenKind::Invalid(_));
        tokens.push(Token { kind, span });
        if invalid && (!recover || fields.active()) {
            break;
        }
        if let Some(delimiter) = literal
            && let Err(token) = fields.text(&mut lexer, &mut tokens, delimiter)
        {
            tokens.push(token);
            break;
        }
    }
    if !matches!(tokens.last().map(|t| &t.kind), Some(TokenKind::Invalid(_)))
        && let Some(invalid) = fields.incomplete(text.len())
    {
        tokens.push(invalid);
    }
    if !recover && matches!(tokens.last().map(|t| &t.kind), Some(TokenKind::Invalid(_))) {
        return tokens;
    }
    tokens.push(Token {
        kind: TokenKind::Eof,
        span: text.len()..text.len(),
    });
    tokens
}

/// Parse only the ASCII decimal prefix while keeping the source byte range.
/// A separator must have a digit on each side within the same component.
fn decimal(raw: &str, preceded_by_minus: bool) -> (TokenKind, usize) {
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut float = false;
    let mut exponent = false;
    let mut separated = false;
    loop {
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
            if bytes.get(i) == Some(&b'_') {
                i += 1;
                separated = true;
                if !bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    return (
                        TokenKind::Invalid("a numeric separator must be between digits".into()),
                        i,
                    );
                }
            }
        }
        match bytes.get(i) {
            Some(b'.') if !float && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) => {
                float = true;
                i += 1;
            }
            Some(b'e' | b'E') if !exponent => {
                float = true;
                exponent = true;
                i += 1;
                if matches!(bytes.get(i), Some(b'+' | b'-')) {
                    i += 1;
                }
                if !bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    return (
                        TokenKind::Invalid("expected decimal digits in exponent".into()),
                        i,
                    );
                }
            }
            _ => break,
        }
    }
    let digits = &raw[..i];
    let unseparated;
    let digits = if separated {
        unseparated = digits.replace('_', "");
        &unseparated
    } else {
        digits
    };
    let kind = if float {
        match digits.parse::<f64>() {
            Ok(value) if value.is_finite() => TokenKind::Float(value),
            _ => TokenKind::Invalid("expected a finite floating-point literal".into()),
        }
    } else {
        match digits.parse::<u64>() {
            Ok(value) if value <= i64::MAX as u64 => TokenKind::Int(value as i64),
            Ok(value) if value == i64::MIN.unsigned_abs() && preceded_by_minus => {
                TokenKind::MinMagnitude
            }
            _ => TokenKind::Invalid("integer literal is outside the signed 64-bit range".into()),
        }
    };
    (kind, i)
}

impl TokenKind {
    /// A member or argument label is unambiguous even when it is a U keyword.
    pub fn is_word(&self) -> bool {
        use TokenKind::*;
        matches!(
            self,
            Ident(_)
                | Let
                | Const
                | Fn
                | Class
                | Mod
                | Module
                | Extern
                | Enum
                | Interface
                | Impl
                | For
                | In
                | Match
                | Use
                | Pub
                | As
                | If
                | Else
                | While
                | Return
                | True
                | False
                | Break
                | Continue
                | With
                | Try
                | Except
                | Finally
                | Raise
        )
    }
}
