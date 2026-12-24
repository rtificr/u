//! A long literal is a single token, independent of parser nesting depth.
use u_syntax::{TokenKind, lex, lex_recovering, parse, parse_recovering};

#[test]
fn long_print_literal_is_one_token_with_the_full_byte_span() {
    let text = "x".repeat(200_000);
    let source = format!(r#"print("{text}")"#);
    let tokens = lex("large.u", &source).unwrap();
    assert_eq!(tokens.len(), 5);
    assert_eq!(tokens[2].span, 6..source.len() - 1);
    assert!(matches!(&tokens[2].kind, TokenKind::Str(value) if value == &text));
    assert_eq!(parse("large.u", &source).unwrap().items.len(), 1);
    let (program, diagnostics) = parse_recovering("large.u", &source);
    assert!(diagnostics.is_empty());
    assert_eq!(program.items.len(), 1);
}

#[test]
fn long_escaped_strings_comments_and_formatted_fields_are_stack_bounded() {
    let comment = "#é🦀".repeat(30_000);
    let text = "π".repeat(100_000);
    let escapes = r#"\"\\\n\t\0π"#.repeat(20_000);
    let decoded = "\"\\\n\t\0π".repeat(20_000);
    let source = format!("{comment}\n\"{escapes}\"\nf\"{text}{{len(\"{text}\")}}\"");
    let tokens = lex("large.u", &source).unwrap();
    assert_eq!(tokens[0].span, comment.len()..comment.len() + 1);
    assert!(matches!(&tokens[1].kind, TokenKind::Str(value) if value == &decoded));
    assert!(
        tokens
            .iter()
            .any(|t| matches!(&t.kind, TokenKind::FStringText(value) if value == &text))
    );
    assert!(
        tokens
            .iter()
            .any(|t| matches!(&t.kind, TokenKind::Str(value) if value == &text))
    );
    assert_eq!(parse("large.u", &source).unwrap().items.len(), 2);
}

#[test]
fn long_invalid_literals_keep_escape_spans_and_recovery_boundaries() {
    let body = "x".repeat(200_000);
    let source = format!("\"{body}\\é\"\nlet next = 1");
    let error = lex("large.u", &source).unwrap_err();
    assert_eq!(error.message, "invalid string escape");
    assert_eq!(error.span.offset(), 1 + body.len());
    assert_eq!(error.span.len(), "\\é".len());
    let tokens = lex_recovering(&source);
    assert!(tokens.iter().any(|t| matches!(t.kind, TokenKind::Let)));

    for tail in ["\\", "\\q\nlet hidden = 1", "\\\nlet hidden = 1\""] {
        let source = format!("\"{body}{tail}");
        let tokens = lex_recovering(&source);
        assert_eq!(tokens.len(), 2);
        assert_eq!(tokens[0].span, 0..source.len());
        assert!(matches!(&tokens[0].kind, TokenKind::Invalid(msg) if msg == "unterminated string"));
        assert!(matches!(tokens[1].kind, TokenKind::Eof));
    }
    assert!(lex("multi.u", "\"line\nline\"").is_ok());
}
