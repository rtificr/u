//! Cheap, lossless source analysis used for editor features while a program is
//! incomplete. Compiler diagnostics remain authoritative when parsing succeeds.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Ident,
    Keyword,
    Number,
    String,
    FStringStart,
    FStringEnd,
    /// Interpolation braces delimit expressions but remain visible to
    /// semantic highlighting, unlike ordinary block punctuation.
    Field(char),
    Comment,
    /// The `@` that starts a declaration decorator in the parser grammar.
    Attribute,
    Punct(char),
    Operator,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
    pub span: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Method,
    Field,
    Class,
    Enum,
    Interface,
    Variable,
    Constant,
    Module,
    Parameter,
    TypeParameter,
    EnumMember,
}

impl SymbolKind {
    pub fn lsp_kind(self) -> u32 {
        match self {
            Self::Module => 2,
            Self::Class => 5,
            Self::Interface => 11,
            Self::Function => 12,
            Self::Method => 6,
            Self::Field => 8,
            Self::Variable | Self::Parameter => 13,
            Self::Constant => 14,
            Self::Enum => 10,
            Self::EnumMember => 22,
            Self::TypeParameter => 26,
        }
    }
    pub fn completion_kind(self) -> u32 {
        match self {
            Self::Function => 3,
            Self::Method => 2,
            Self::Field => 5,
            Self::Class => 7,
            Self::Interface => 8,
            Self::Enum => 13,
            Self::EnumMember => 20,
            Self::TypeParameter => 25,
            Self::Module => 9,
            Self::Variable | Self::Parameter => 6,
            Self::Constant => 21,
        }
    }
    pub fn semantic_kind(self) -> u32 {
        match self {
            Self::Module => SEM_NAMESPACE,
            Self::Class => 2,
            Self::Enum => SEM_ENUM,
            Self::EnumMember => SEM_ENUM_MEMBER,
            Self::TypeParameter => SEM_TYPE_PARAMETER,
            Self::Interface => 4,
            Self::Function => SEM_FUNCTION,
            Self::Method => SEM_METHOD,
            Self::Field => SEM_PROPERTY,
            Self::Parameter => SEM_PARAMETER,
            Self::Variable | Self::Constant => SEM_VARIABLE,
        }
    }
}

/// Indices into the semantic-token legend advertised by the server.
pub const SEM_NAMESPACE: u32 = 0;
pub const SEM_TYPE: u32 = 1;
pub const SEM_ENUM: u32 = 3;
pub const SEM_TYPE_PARAMETER: u32 = 6;
pub const SEM_PARAMETER: u32 = 7;
pub const SEM_VARIABLE: u32 = 8;
pub const SEM_PROPERTY: u32 = 9;
pub const SEM_ENUM_MEMBER: u32 = 10;
pub const SEM_FUNCTION: u32 = 12;
pub const SEM_METHOD: u32 = 13;
pub const SEM_MACRO: u32 = 14;
pub const SEM_KEYWORD: u32 = 15;
// Keep these indices in lock-step with the legend in `initialize_result`.
// `macro` and `modifier` occupy 14 and 16 in the standard LSP legend.
pub const SEM_COMMENT: u32 = 17;
pub const SEM_STRING: u32 = 18;
pub const SEM_NUMBER: u32 = 19;
pub const SEM_OPERATOR: u32 = 20;

pub const MOD_DECLARATION: u32 = 1;
pub const MOD_READONLY: u32 = 1 << 2;
pub const MOD_DEFAULT_LIBRARY: u32 = 1 << 3;

pub const KEYWORDS: &[&str] = &[
    "let",
    "const",
    "fn",
    "class",
    "mod",
    "module",
    "extern",
    "enum",
    "interface",
    "impl",
    "for",
    "in",
    "match",
    "use",
    "pub",
    "as",
    "if",
    "else",
    "while",
    "break",
    "continue",
    "with",
    "try",
    "except",
    "finally",
    "raise",
    "return",
    "true",
    "false",
];

pub fn lex(text: &str) -> Vec<Token> {
    // Keep the compiler's actual tokens even when a later literal or
    // field is incomplete. Re-lexing quoted text as code invents names.
    let mut consumed = 0;
    let mut literal = false;
    let mut tokens = u_syntax::lex_recovering(text)
        .into_iter()
        .filter_map(|mut token| {
            // A lexer error may point back to the opening delimiter. Keep
            // completed field tokens intact, or cover the entire remaining
            // literal when its closing quote is missing.
            let broken_literal = literal && matches!(token.kind, u_syntax::TokenKind::Invalid(_));
            if broken_literal {
                token.span = consumed..text.len();
            }
            literal = matches!(
                token.kind,
                u_syntax::TokenKind::FStringStart | u_syntax::TokenKind::FStringClose
            );
            if token.span.start < consumed || token.span.is_empty() {
                return None;
            }
            let kind = match token.kind {
                u_syntax::TokenKind::Ident(_) => TokenKind::Ident,
                u_syntax::TokenKind::Int(_) | u_syntax::TokenKind::Float(_) => TokenKind::Number,
                u_syntax::TokenKind::Str(_)
                | u_syntax::TokenKind::FStringText(_)
                | u_syntax::TokenKind::FStringFormat(_) => TokenKind::String,
                u_syntax::TokenKind::FStringStart => TokenKind::FStringStart,
                u_syntax::TokenKind::FStringEnd => TokenKind::FStringEnd,
                u_syntax::TokenKind::FStringOpen => TokenKind::Field('{'),
                u_syntax::TokenKind::FStringClose => TokenKind::Field('}'),
                u_syntax::TokenKind::FStringDebug => TokenKind::Operator,
                u_syntax::TokenKind::Invalid(ref message)
                    if broken_literal
                        || matches!(
                            message.as_str(),
                            "unterminated string"
                                | "unterminated formatted string"
                                | "invalid string escape"
                        ) =>
                {
                    TokenKind::String
                }
                _ if text.as_bytes()[token.span.start].is_ascii_digit() => TokenKind::Number,
                u_syntax::TokenKind::At => TokenKind::Attribute,
                u_syntax::TokenKind::Newline | u_syntax::TokenKind::Eof => return None,
                u_syntax::TokenKind::LParen => TokenKind::Punct('('),
                u_syntax::TokenKind::RParen => TokenKind::Punct(')'),
                u_syntax::TokenKind::LBracket => TokenKind::Punct('['),
                u_syntax::TokenKind::RBracket => TokenKind::Punct(']'),
                u_syntax::TokenKind::Dot if text[token.span.start..].starts_with("...") => {
                    // An ellipsis is one operator, never three receiver dots.
                    token.span.end = token.span.start + 3;
                    TokenKind::Operator
                }
                u_syntax::TokenKind::Dot => TokenKind::Punct('.'),
                u_syntax::TokenKind::LBrace => TokenKind::Punct('{'),
                u_syntax::TokenKind::RBrace => TokenKind::Punct('}'),
                u_syntax::TokenKind::Colon => TokenKind::Punct(':'),
                u_syntax::TokenKind::Comma => TokenKind::Punct(','),
                u_syntax::TokenKind::Semi => TokenKind::Punct(';'),
                u_syntax::TokenKind::Let
                | u_syntax::TokenKind::Const
                | u_syntax::TokenKind::Fn
                | u_syntax::TokenKind::Class
                | u_syntax::TokenKind::Mod
                | u_syntax::TokenKind::Module
                | u_syntax::TokenKind::Extern
                | u_syntax::TokenKind::Enum
                | u_syntax::TokenKind::Interface
                | u_syntax::TokenKind::Impl
                | u_syntax::TokenKind::For
                | u_syntax::TokenKind::In
                | u_syntax::TokenKind::Match
                | u_syntax::TokenKind::Use
                | u_syntax::TokenKind::Pub
                | u_syntax::TokenKind::As
                | u_syntax::TokenKind::If
                | u_syntax::TokenKind::Else
                | u_syntax::TokenKind::While
                | u_syntax::TokenKind::Break
                | u_syntax::TokenKind::Continue
                | u_syntax::TokenKind::With
                | u_syntax::TokenKind::Try
                | u_syntax::TokenKind::Except
                | u_syntax::TokenKind::Finally
                | u_syntax::TokenKind::Raise
                | u_syntax::TokenKind::Return
                | u_syntax::TokenKind::True
                | u_syntax::TokenKind::False => TokenKind::Keyword,
                _ => TokenKind::Operator,
            };
            consumed = token.span.end;
            Some(Token {
                kind,
                text: text[token.span.clone()].into(),
                span: token.span,
            })
        })
        .collect::<Vec<_>>();
    // The compiler skips comments. A '#' inside a nested quoted literal,
    // escaped f-string text or a format specifier is already covered by a
    // token. Only inspect trivia between tokens to avoid overlapping spans.
    if text.contains('#') {
        let mut comments = Vec::new();
        let mut cursor = 0;
        let mut collect = |mut cursor: usize, end: usize| {
            while let Some(hash) = text[cursor..end].find('#') {
                let start = cursor + hash;
                cursor = text[start..end].find('\n').map_or(end, |n| start + n);
                comments.push(Token {
                    kind: TokenKind::Comment,
                    text: text[start..cursor].into(),
                    span: start..cursor,
                });
            }
        };
        for token in &tokens {
            collect(cursor, token.span.start);
            cursor = token.span.end;
        }
        collect(cursor, text.len());
        if !comments.is_empty() {
            tokens.extend(comments);
            tokens.sort_by_key(|token| token.span.start);
        }
    }
    tokens
}

/// Argument labels may include U keywords even when the same spelling
/// would be illegal for a local declaration or rename.
pub fn is_label(name: &str) -> bool {
    KEYWORDS.contains(&name) || matches!(name, "self" | "super" | "_") || is_identifier(name)
}

pub fn is_identifier(name: &str) -> bool {
    let Ok(tokens) = u_syntax::lex("<rename>", name) else {
        return false;
    };
    tokens.len() == 2
        && matches!(tokens[0].kind, u_syntax::TokenKind::Ident(_))
        && tokens[0].span == (0..name.len())
        && !matches!(name, "self" | "super" | "_")
}

impl SymbolKind {
    pub fn is_type(self) -> bool {
        matches!(
            self,
            Self::Class | Self::Enum | Self::Interface | Self::TypeParameter
        )
    }
    pub fn is_function(self) -> bool {
        matches!(self, Self::Function | Self::Method)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Index;
    #[test]
    fn ellipsis_is_one_operator_in_spreads_and_subscripts() {
        let tokens = lex("f(...xs, ...:kw, grid[..., -1])");
        let ellipses = tokens
            .iter()
            .filter(|t| t.text == "...")
            .collect::<Vec<_>>();
        assert_eq!(ellipses.len(), 3);
        assert!(
            ellipses
                .iter()
                .all(|t| t.kind == TokenKind::Operator && t.span.len() == 3)
        );
    }

    fn symbols(source: &str) -> Index {
        Index::new(source, None)
    }
    fn identifiers(source: &str, name: &str) -> Vec<Token> {
        lex(source)
            .into_iter()
            .filter(|t| t.kind == TokenKind::Ident && t.text == name)
            .collect()
    }
    fn semantic_token(_tokens: &[Token], index: &Index, i: usize) -> Option<(u32, u32)> {
        index.semantic(i, None)
    }

    #[test]
    fn interpolated_strings_protect_literal_text_and_only_color_real_comments() {
        let source = r##"let broken = $
let debug = f"123 # {{ignored}} {show("#inner", value: score)=} {score:.2f}" # actual
let unfinished = f"# use hidden"##;
        let tokens = lex(source);
        assert!(
            tokens
                .windows(2)
                .all(|pair| pair[0].span.end <= pair[1].span.start)
        );
        assert_eq!(
            tokens
                .iter()
                .filter(|t| t.kind == TokenKind::Comment)
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            ["# actual"]
        );
        assert_eq!(identifiers(source, "score").len(), 2);
        for name in ["ignored", "inner", "hidden", "f"] {
            assert!(identifiers(source, name).is_empty());
        }
        for literal in ["123 # {{ignored}} ", "\"#inner\"", ":.2f", "# use hidden"] {
            assert!(
                tokens
                    .iter()
                    .any(|t| t.text == literal && t.kind == TokenKind::String),
                "{literal} {tokens:?}"
            );
        }
        assert!(tokens.iter().any(|t| t.text == "="
            && t.kind == TokenKind::Operator
            && t.span.start > source.find("score").unwrap()));
    }

    #[test]
    fn comments_and_strings_do_not_produce_references() {
        let source = "# count\nlet count = \"count\"\nfn f(count: int) { count }";
        assert_eq!(identifiers(source, "count").len(), 3);
        assert_eq!(
            symbols(source)
                .symbols
                .iter()
                .filter(|symbol| symbol.name == "count")
                .count(),
            2
        );
    }

    #[test]
    fn imports_declare_modules_and_module_calls_are_methods() {
        let source = "use torch as pt\nlet values = pt.tensor([1.0])";
        let tokens = lex(source);
        let symbols = symbols(source);
        let module = symbols
            .symbols
            .iter()
            .find(|symbol| symbol.name == "pt")
            .unwrap();
        assert_eq!(module.kind, SymbolKind::Module);
        let tensor = tokens
            .iter()
            .position(|token| token.text == "tensor")
            .unwrap();
        assert_eq!(
            semantic_token(&tokens, &symbols, tensor),
            Some((SEM_METHOD, 0))
        );
    }

    #[test]
    fn keyword_argument_names_are_parameters() {
        let tokens = lex("torch.tensor(values, dtype: torch.float32)");
        let symbols = symbols("torch.tensor(values, dtype: torch.float32)");
        let dtype = tokens
            .iter()
            .position(|token| token.text == "dtype")
            .unwrap();
        assert_eq!(
            semantic_token(&tokens, &symbols, dtype),
            Some((SEM_PARAMETER, 0))
        );
    }

    #[test]
    fn standard_semantic_token_indices_match_the_advertised_legend() {
        assert_eq!(SEM_COMMENT, 17);
        assert_eq!(SEM_STRING, 18);
        assert_eq!(SEM_NUMBER, 19);
        assert_eq!(SEM_OPERATOR, 20);
    }

    #[test]
    fn decorators_use_the_parser_grammar_and_receive_macro_tokens() {
        let source = "@lang(\"array\")\nclass Array<T> {}";
        let tokens = lex(source);
        let symbols = symbols(source);
        let at = tokens.iter().position(|token| token.text == "@").unwrap();
        let lang = tokens
            .iter()
            .position(|token| token.text == "lang")
            .unwrap();
        assert_eq!(semantic_token(&tokens, &symbols, at), Some((SEM_MACRO, 0)));
        assert_eq!(
            semantic_token(&tokens, &symbols, lang),
            Some((SEM_MACRO, 0))
        );
        assert!(u_syntax::parse("test.u", source).is_ok());
    }

    #[test]
    fn bracket_array_types_keep_their_type_parameters_semantic() {
        let source = "class Box<T> { let values: [T] = [] }";
        let tokens = lex(source);
        let symbols = symbols(source);
        let parameter = tokens.iter().rposition(|token| token.text == "T").unwrap();
        assert_eq!(
            semantic_token(&tokens, &symbols, parameter),
            Some((SEM_TYPE_PARAMETER, 0))
        );
    }

    #[test]
    fn callable_implementation_headers_are_not_misread_as_functions() {
        let source = "impl fn(value: int) -> int for Doubler { value * 2 }";
        let symbols = symbols(source);
        assert!(
            !symbols
                .symbols
                .iter()
                .any(|symbol| symbol.name == "value" && symbol.kind.is_function())
        );
        assert!(u_syntax::parse("test.u", source).is_ok());
    }

    #[test]
    fn lambda_delimiters_are_semantic_operators() {
        let tokens = lex("let double = |value: int| value * 2");
        let symbols = symbols("let double = |value: int| value * 2");
        for (index, _) in tokens
            .iter()
            .enumerate()
            .filter(|(_, token)| token.text == "|")
        {
            assert_eq!(
                semantic_token(&tokens, &symbols, index),
                Some((SEM_OPERATOR, 0))
            );
        }
    }

    #[test]
    fn impl_for_types_and_generic_parameters_are_semantic() {
        let source = "interface Add<T> { fn add(other: T) -> T }\nclass Score {}\nimpl Add<Score> for Score { fn add(other: Score) -> Score: self }";
        let tokens = lex(source);
        let symbols = symbols(source);
        let generic = tokens.iter().position(|token| token.text == "T").unwrap();
        assert_eq!(
            semantic_token(&tokens, &symbols, generic),
            Some((SEM_TYPE_PARAMETER, MOD_DECLARATION))
        );
        let for_index = tokens.iter().position(|token| token.text == "for").unwrap();
        assert_eq!(
            semantic_token(&tokens, &symbols, for_index),
            Some((SEM_KEYWORD, 0))
        );
        let implementation_method = tokens
            .iter()
            .rposition(|token| token.text == "add")
            .unwrap();
        assert_eq!(
            semantic_token(&tokens, &symbols, implementation_method),
            Some((SEM_METHOD, MOD_DECLARATION))
        );
    }

    #[test]
    fn function_type_parameters_and_iteration_keywords_use_standard_tokens() {
        let source = "fn map<U>(value: Option<int>) -> Option<U> { for item in [value] { item } }";
        let tokens = lex(source);
        let symbols = symbols(source);
        let declaration = tokens.iter().position(|token| token.text == "U").unwrap();
        assert_eq!(
            semantic_token(&tokens, &symbols, declaration),
            Some((SEM_TYPE_PARAMETER, MOD_DECLARATION))
        );
        let in_keyword = tokens.iter().position(|token| token.text == "in").unwrap();
        assert_eq!(
            semantic_token(&tokens, &symbols, in_keyword),
            Some((SEM_KEYWORD, 0))
        );
    }

    #[test]
    fn every_segment_of_an_import_path_is_a_namespace() {
        let source = "use torch.optim as optim";
        let tokens = lex(source);
        let symbols = symbols(source);
        for name in ["torch", "optim"] {
            let index = tokens.iter().position(|token| token.text == name).unwrap();
            assert_eq!(
                semantic_token(&tokens, &symbols, index),
                Some((SEM_NAMESPACE, 0))
            );
        }
    }

    #[test]
    fn enum_variants_receive_enum_member_tokens() {
        let source = "enum Shape<T> { Circle(float) Point }\nlet shape = Circle(1.0)";
        let tokens = lex(source);
        let symbols = symbols(source);
        let reference = tokens
            .iter()
            .rposition(|token| token.text == "Circle")
            .unwrap();
        assert_eq!(
            semantic_token(&tokens, &symbols, reference),
            Some((SEM_ENUM_MEMBER, 0))
        );
    }

    #[test]
    fn enum_types_keep_the_enum_token_at_every_reference() {
        let source = r#"
enum Option<T> { Some(T) None }
fn keep(value: Option<int>) -> Option<int>: value
"#;
        let tokens = lex(source);
        let symbols = symbols(source);
        for (index, token) in tokens
            .iter()
            .enumerate()
            .filter(|(_, token)| token.text == "Option")
        {
            let modifiers = if symbols
                .symbols
                .iter()
                .any(|symbol| symbol.selection == token.span)
            {
                MOD_DECLARATION
            } else {
                0
            };
            assert_eq!(
                semantic_token(&tokens, &symbols, index),
                Some((SEM_ENUM, modifiers))
            );
        }
    }
}
