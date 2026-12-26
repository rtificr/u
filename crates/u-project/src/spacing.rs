//! Edit only horizontal trivia between adjacent tokens. Keep uncertain
//! delimiters intact, including the distinction between generic angles and
//! comparisons. The formatter verifies the full token stream after this pass.
use u_syntax::{Token, TokenKind as K};

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Ordinary,
    Prefix,
    Subscript,
    Compact,
    Generic,
    Member,
    LambdaOpen,
    LambdaClose,
    Generator,
    Yield,
}

fn operand(kind: &K) -> bool {
    matches!(
        kind,
        K::Ident(_)
            | K::True
            | K::False
            | K::Int(_)
            | K::MinMagnitude
            | K::Float(_)
            | K::Str(_)
            | K::RParen
            | K::RBracket
            | K::RBrace
            | K::PlusPlus
            | K::MinusMinus
    )
}

fn roles(source: &str, tokens: &[Token]) -> Vec<Role> {
    // An angle pair can also be a comparison chain, as in a < b > c.
    // Use at most one parse for generic angles and contextual keywords.
    // Keep the token heuristic for incomplete files and interface syntax.
    let program = std::cell::LazyCell::new(|| {
        // A broken statement in a draft must not turn neighboring yields
        // into calls or subscripts. Ordinary files and generated interfaces
        // only need the strict parse for disambiguating angle brackets.
        if tokens
            .windows(2)
            .any(|pair| matches!(pair[0].kind, K::Fn) && matches!(pair[1].kind, K::Star))
        {
            let (program, errors) = u_syntax::parse_recovering("<format>", source);
            (program, errors.is_empty())
        } else {
            u_syntax::parse("<format>", source)
                .map(|program| (program, true))
                .unwrap_or_default()
        }
    });
    // The same spellings can name an ordinary function, variable or member.
    let yields = std::cell::LazyCell::new(|| {
        u_syntax::statements(&program.0)
            .into_iter()
            .filter_map(|stmt| match stmt {
                u_syntax::Stmt::Yield {
                    span, delegated, ..
                } => Some((span.start, (span.end, *delegated))),
                _ => None,
            })
            .collect::<std::collections::HashMap<_, _>>()
    });
    let generic = |index: usize, roles: &[Role], in_yield: bool| {
        if index >= 2
            && (roles[index - 2] == Role::Generator
                || matches!(
                    tokens[index - 2].kind,
                    K::Fn | K::Class | K::Enum | K::Interface | K::Impl | K::For
                ))
        {
            return true;
        }
        let (parsed, complete) = &*program;
        // Recovered yields retain the annotations of their operands.
        // A comparison such as `yield (a < b > c)` still has two operators.
        if !complete && !in_yield {
            return true;
        }
        let types = &parsed.annotations;
        let offset = tokens[index].span.start;
        let next = types.partition_point(|ty| ty.span.end <= offset);
        types.get(next).is_some_and(|ty| ty.span.contains(&offset))
    };
    let mut result = vec![Role::Ordinary; tokens.len()];
    let mut brackets = Vec::new();
    let mut angles = Vec::new();
    let mut lambda_header = false;
    let mut yield_end = 0;
    for (i, token) in tokens.iter().enumerate() {
        let previous = if i > 0 {
            &tokens[i - 1].kind
        } else {
            &K::Newline
        };
        let prior = if i == 0 {
            Role::Ordinary
        } else {
            result[i - 1]
        };
        let after_value = prior == Role::Member || (prior != Role::Yield && operand(previous));
        let qualified = matches!(previous, K::Colon)
            && i >= 2
            && matches!(tokens[i - 2].kind, K::Colon)
            && tokens[i - 2].span.end == tokens[i - 1].span.start;
        let member = token.kind.is_word() && (matches!(previous, K::Dot) || qualified);
        if member {
            result[i] = Role::Member;
        }
        match token.kind {
            K::Star if matches!(previous, K::Fn) && prior != Role::Member => {
                result[i] = Role::Generator;
            }
            K::Ident(ref word) if word == "yield" => {
                if let Some((end, _)) = yields.get(&token.span.start) {
                    yield_end = yield_end.max(*end);
                    result[i] = Role::Yield;
                }
            }
            K::Ident(ref word)
                if word == "from"
                    && prior == Role::Yield
                    && matches!(yields.get(&tokens[i - 1].span.start), Some((_, true))) =>
            {
                result[i] = Role::Yield;
            }
            K::LBrace | K::LParen | K::LBracket => {
                let role = match token.kind {
                    K::LBracket if after_value => Role::Subscript,
                    K::LBrace
                        if prior == Role::Yield
                            || matches!(
                                previous,
                                K::Eq
                                    | K::Comma
                                    | K::LParen
                                    | K::LBracket
                                    | K::Colon
                                    | K::Dot
                                    | K::Return
                            ) =>
                    {
                        Role::Compact
                    }
                    _ => Role::Ordinary,
                };
                result[i] = role;
                brackets.push(role);
            }
            K::RBrace | K::RParen | K::RBracket => {
                result[i] = brackets.pop().unwrap_or(Role::Ordinary)
            }
            K::Colon if !lambda_header && brackets.last() == Some(&Role::Subscript) => {
                result[i] = Role::Subscript
            }
            K::Star | K::Minus | K::At | K::Power | K::Amp if !after_value => {
                result[i] = Role::Prefix
            }
            K::Tilde | K::Bang => result[i] = Role::Prefix,
            K::Pipe if lambda_header || !after_value => {
                result[i] = if lambda_header {
                    Role::LambdaClose
                } else {
                    Role::LambdaOpen
                };
                lambda_header = !lambda_header;
            }
            K::Less
                if matches!(previous, K::Ident(_))
                    && !tokens
                        .get(i + 1)
                        .is_some_and(|t| matches!(t.kind, K::Less | K::LessEq)) =>
            {
                angles.push((i, token.span.start < yield_end))
            }
            K::Greater | K::GreaterEq => {
                if let Some((index, in_yield)) = angles.pop()
                    && generic(index, &result, in_yield)
                {
                    result[index] = Role::Generic;
                    result[i] = Role::Generic;
                }
            }
            K::Semi | K::Newline | K::AndAnd | K::OrOr | K::Eq | K::EqEq | K::NotEq => {
                angles.clear()
            }
            _ => {}
        }
    }
    result
}

fn spacing(left: &K, right: &K, a: Role, b: Role) -> Option<&'static str> {
    use K::*;
    if matches!(left, Newline | Eof) || matches!(right, Newline | Eof) {
        return None;
    }
    if b == Role::Generator || (a == Role::Generator && matches!(right, LParen)) {
        return Some("");
    }
    if a == Role::Yield && matches!(right, LParen | Dot) {
        return Some(" ");
    }
    if matches!((left, right), (Eq | Comma | Semi | LBrace, Dot))
        || (a != Role::Member && matches!((left, right), (Let | Const | For | As, Dot)))
    {
        return Some(" ");
    }
    // A nested lambda needs a gap between its opening pipe and the
    // previous closing pipe, or the lexer would read a logical OR.
    if matches!((left, right), (Pipe, Pipe | OrOr)) {
        return Some(" ");
    }
    if a == Role::LambdaOpen || b == Role::LambdaClose {
        return Some("");
    }
    // Keep distinct operator tokens distinct (including double dereference).
    if matches!(
        (left, right),
        (Star, Star)
            | (Minus, Minus)
            | (Amp, Amp)
            | (Slash, Slash | SlashEq)
            | (Less, Less | LessEq)
            | (Greater, Greater | GreaterEq)
            | (Plus, Plus)
            | (Minus, Greater)
            | (Int(_), Dot)
            | (Dot, Int(_))
            | (
                Greater
                    | Less
                    | Bang
                    | Eq
                    | Plus
                    | Minus
                    | Star
                    | Power
                    | At
                    | Slash
                    | FloorDiv
                    | Amp
                    | Pipe
                    | Caret
                    | Percent,
                Eq
            )
    ) {
        return None;
    }
    if matches!((left, right), (Comma, Colon)) && b == Role::Subscript {
        return Some(" ");
    }
    if matches!(right, Comma | Semi | RParen | RBracket | Colon | Dot)
        || matches!(left, Dot | LParen | LBracket)
        || matches!((left, right), (LBrace, RBrace))
    {
        return Some("");
    }
    if matches!(left, Colon) && (a == Role::Subscript || b == Role::Member) {
        return Some("");
    }
    if matches!(
        left,
        Comma | Semi | Colon | Eq | Arrow | EqEq | NotEq | LessEq | AndAnd
    ) || matches!(right, Eq | Arrow | EqEq | NotEq | LessEq | AndAnd)
    {
        return Some(" ");
    }
    if a == Role::Prefix
        || (a == Role::Compact && matches!(left, LBrace))
        || (b == Role::Compact && matches!(right, RBrace))
    {
        return Some("");
    }
    if (a == Role::Generic && matches!(left, Less)) || b == Role::Generic {
        return Some("");
    }
    if matches!(right, LParen)
        && (matches!(left, Ident(_) | Fn | RParen | RBracket)
            || matches!(a, Role::Generic | Role::Member))
    {
        return Some("");
    }
    if matches!(right, LBracket) && b == Role::Subscript {
        return Some("");
    }
    if matches!(right, PlusPlus | MinusMinus) {
        return Some("");
    }
    Some(" ")
}

pub(crate) fn normalize(source: &str, tokens: &[Token]) -> String {
    let roles = roles(source, tokens);
    let mut result = String::with_capacity(source.len());
    let mut cursor = 0;
    for (i, pair) in tokens.windows(2).enumerate() {
        let (left, right) = (&pair[0], &pair[1]);
        let gap = left.span.end..right.span.start;
        let current = &source[gap.clone()];
        if !current.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\x0c')) {
            continue;
        }
        let Some(replacement) = spacing(&left.kind, &right.kind, roles[i], roles[i + 1]) else {
            continue;
        };
        if replacement != current {
            result.push_str(&source[cursor..gap.start]);
            result.push_str(replacement);
            cursor = gap.end;
        }
    }
    result.push_str(&source[cursor..]);
    result
}
