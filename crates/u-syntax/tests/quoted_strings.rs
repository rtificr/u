//! String tokens retain physical source ranges. Only literal text is
//! decoded. Expressions inside fields always use the ordinary lexer.
use u_syntax::{
    ExprKind, Stmt, StringPart, TokenKind as K, lex, lex_recovering, parse, parse_recovering,
    statements,
};

const DELIMITERS: [&str; 4] = ["'", "\"", "'''", "\"\"\""];
const FORMATTED: [&str; 10] = ["f", "F", "fr", "fR", "Fr", "FR", "rf", "rF", "Rf", "RF"];

fn text(source: &str) -> String {
    let tokens = lex("literal.u", source).unwrap_or_else(|e| panic!("{source:?}: {e:?}"));
    assert_eq!(tokens.len(), 2, "{source:?}");
    assert_eq!(tokens[0].span, 0..source.len());
    assert_eq!(tokens[1].span, source.len()..source.len());
    let K::Str(s) = &tokens[0].kind else {
        panic!("{tokens:?}")
    };
    s.clone()
}

fn formatted(source: &str) -> Vec<StringPart> {
    let mut program = parse("literal.u", source).unwrap_or_else(|e| panic!("{source:?}: {e:?}"));
    assert_eq!(program.items.len(), 1);
    let Stmt::Expr(expr) = program.items.remove(0) else {
        panic!()
    };
    assert_eq!(expr.span, 0..source.len());
    let ExprKind::Interpolated(parts) = expr.kind else {
        panic!()
    };
    parts
}

#[test]
fn plain_and_raw_literals_preserve_byte_ranges_line_endings_and_comments() {
    let lines = "first\nβ\r\n# use hidden\r最後 🚀";
    for delimiter in DELIMITERS {
        for prefix in ["", "r", "R"] {
            let src = format!("{prefix}{delimiter}{lines}{delimiter}");
            assert_eq!(text(&src), lines);
            assert_eq!(text(&format!("{prefix}{delimiter}{delimiter}")), "");
            let raw = r#"\n\t\r\0\\\"\'"#;
            let decoded = if prefix.is_empty() {
                "\n\t\r\0\\\"'"
            } else {
                raw
            };
            assert_eq!(
                text(&format!("{prefix}{delimiter}{raw}{delimiter}")),
                decoded
            );
            let script = format!("# 'ignored'\nlet a={src} # \"ignored\"\nlet b=0");
            let parsed = parse("literal.u", &script).unwrap();
            assert_eq!(parsed.items.len(), 2);
            assert!(
                !statements(&parsed)
                    .iter()
                    .any(|s| matches!(s, Stmt::Use { .. }))
            );
        }
        let body = "\\d+\\s*(?P<name>\\w+)\\x41\\u0020\\\n\\\r\n";
        assert_eq!(text(&format!("R{delimiter}{body}{delimiter}")), body);
    }
    assert_eq!(text(r#""I've read 'U'""#), "I've read 'U'");
    assert_eq!(text(r#"'I\'ve read "U"'"#), r#"I've read "U""#);
}

#[test]
fn triple_strings_allow_one_or_two_matching_quotes_and_stop_at_the_first_complete_delimiter() {
    for mark in ["'", "\""] {
        let delimiter = mark.repeat(3);
        let body = format!("a{mark}b{mark}{mark}c");
        assert_eq!(text(&format!("{delimiter}{body}{delimiter}")), body);
        let src = format!("r{delimiter}left\\{mark}{delimiter}+3");
        let tokens = lex("literal.u", &src).unwrap();
        assert_eq!(tokens[0].kind, K::Str(format!("left\\{mark}")));
        assert_eq!(tokens[0].span, 0..src.len() - 2);
        assert_eq!(tokens[1].kind, K::Plus);
        assert_eq!(tokens[2].kind, K::Int(3));
    }
}

#[test]
fn case_variants_and_quotes_share_the_original_token_protocol() {
    for prefix in FORMATTED {
        for delimiter in DELIMITERS {
            let opener = format!("{prefix}{delimiter}");
            let body = "🧪\\n{{\r\n";
            let tail = "}}# end\n";
            let source = format!("{opener}{body}{{n:03}}{tail}{delimiter}");
            let tokens = lex("literal.u", &source).unwrap();
            let decoded = if prefix.len() == 1 {
                "🧪\n{\r\n"
            } else {
                "🧪\\n{\r\n"
            };
            let expected = [
                (K::FStringStart, opener.as_str()),
                (K::FStringText(decoded.into()), body),
                (K::FStringOpen, "{"),
                (K::Ident("n".into()), "n"),
                (K::FStringFormat("03".into()), ":03"),
                (K::FStringClose, "}"),
                (K::FStringText("}# end\n".into()), tail),
                (K::FStringEnd, delimiter),
                (K::Eof, ""),
            ];
            assert_eq!(tokens.len(), expected.len(), "{source:?}");
            let mut offset = 0;
            for (token, (kind, raw)) in tokens.iter().zip(expected) {
                assert_eq!(token.kind, kind, "{source:?}");
                assert_eq!(token.span, offset..offset + raw.len(), "{source:?}");
                assert_eq!(&source[token.span.clone()], raw);
                offset += raw.len();
            }
            assert_eq!(offset, source.len());
            let parts = formatted(&source);
            let StringPart::Field {
                format,
                format_span: Some(span),
                ..
            } = &parts[1]
            else {
                panic!()
            };
            assert_eq!(format, "03");
            assert_eq!(&source[span.clone()], "03");
            assert!(formatted(&format!("{opener}{delimiter}")).is_empty());
        }
    }
}

#[test]
fn raw_backslashes_escape_only_the_next_matching_quote_and_never_a_brace() {
    for delimiter in DELIMITERS {
        for n in 0..=9 {
            let slashes = "\\".repeat(n);
            let suffix = if n % 2 == 1 { "next" } else { "" };
            let body = if n % 2 == 1 {
                format!("row{slashes}{delimiter}{suffix}")
            } else {
                format!("row{slashes}")
            };
            let source = format!("r{delimiter}{body}{delimiter}");
            assert_eq!(text(&source), body);
            let formatted_source = format!("f{source}");
            let parts = formatted(&formatted_source);
            assert!(matches!(&parts[..],[StringPart::Text(actual)] if *actual==body));
            let source = format!("RF{delimiter}{slashes}{{x}}{delimiter}");
            let parts = formatted(&source);
            assert!(matches!(parts.last(), Some(StringPart::Field { .. })));
            if n > 0 {
                assert!(matches!(&parts[0],StringPart::Text(actual) if *actual==slashes));
            }
        }
    }
    let parts = formatted(r#"rF"\{{\}}\{x}\t""#);
    assert!(matches!(&parts[0],StringPart::Text(s) if s==r"\{\}\"));
    assert!(matches!(&parts[1], StringPart::Field { .. }));
    assert!(matches!(&parts[2],StringPart::Text(s) if s==r"\t"));
}

#[test]
fn nested_fields_restore_raw_state_depth_delimiters_and_debug_spelling() {
    for delimiter in DELIMITERS {
        let lookup = format!("row[{delimiter}loss{delimiter}]");
        let inner = format!("F{delimiter}inner\\n{{ {lookup} = :.2f}}{delimiter}");
        let source = format!("rf{delimiter}\\d{{{inner}}}\\w{delimiter}");
        let parts = formatted(&source);
        assert!(matches!(&parts[0],StringPart::Text(s) if s==r"\d"));
        assert!(matches!(&parts[2],StringPart::Text(s) if s==r"\w"));
        let StringPart::Field { expr, .. } = &parts[1] else {
            panic!()
        };
        assert_eq!(&source[expr.span.clone()], inner);
        let ExprKind::Interpolated(nested) = &expr.kind else {
            panic!()
        };
        assert!(matches!(&nested[0],StringPart::Text(s) if s=="inner\n"));
        assert!(matches!(&nested[1],StringPart::Text(s) if *s==format!(" {lookup} = ")));
        let StringPart::Field {
            expr,
            format,
            format_span: Some(span),
        } = &nested[2]
        else {
            panic!()
        };
        assert_eq!(&source[expr.span.clone()], lookup);
        assert_eq!(format, ".2f");
        assert_eq!(&source[span.clone()], format);
    }
    let script = r###"Fr'''not # a comment { # } ''' use hidden
        call(arg: {"µ": f'#{row["k"]}'}, data: x[0:3])
    } \W'''"###;
    let parts = formatted(script);
    assert_eq!(parts.len(), 3);
    assert!(matches!(&parts[2],StringPart::Text(s) if s==r" \W"));
}

#[test]
fn format_scanning_uses_the_enclosing_delimiter() {
    for (source, spec) in [
        (r#"F'{x:">4}'"#, r#"">4"#),
        (r#"f"{x:'>5}""#, "'>5"),
        (r#"f'''{x:'<9}'''"#, "'<9"),
        (r#"RF"""{x:"<9}""""#, r#""<9"#),
    ] {
        let parts = formatted(source);
        let StringPart::Field {
            format,
            format_span: Some(span),
            ..
        } = &parts[0]
        else {
            panic!()
        };
        assert_eq!(format, spec, "{source}");
        assert_eq!(&source[span.clone()], spec);
    }
}

#[test]
fn prefixes_are_adjacent_only_and_do_not_steal_identifiers() {
    for name in [
        "r", "RF", "fr", "_r", "ref", "ff", "rr", "frf", "rf2", "arrayF", "fRtest",
    ] {
        let space = if matches!(name, "r" | "RF" | "fr") {
            " "
        } else {
            ""
        };
        let source = format!("{name}{space}'\\n'");
        let tokens = lex("literal.u", &source).unwrap();
        assert_eq!(tokens[0].kind, K::Ident(name.into()));
        assert_eq!(tokens[1].kind, K::Str("\n".into()));
    }
    parse(
        "literal.u",
        "let r=1\nlet F=2\nlet fr=3\nlet RF=4\nr+F+fr+RF",
    )
    .unwrap();
}

#[test]
fn invalid_escapes_point_to_the_backslash_and_one_utf8_scalar() {
    for prefix in ["", "f", "F"] {
        for delimiter in DELIMITERS {
            for bad in ["z", "x41", "u1234", "b", "é", "😀", "{"] {
                let source =
                    format!("# 🦀\nlet x={prefix}{delimiter}🧊\\n\\{bad}x{delimiter}\nuse after");
                let error = lex("literal.u", &source).unwrap_err();
                assert_eq!(error.message, "invalid string escape", "{source:?}");
                let at = source.find(&format!("\\{bad}")).unwrap();
                assert_eq!(error.span.offset(), at);
                assert_eq!(error.span.len(), 1 + bad.chars().next().unwrap().len_utf8());
                let tokens = lex_recovering(&source);
                let visible = tokens.iter().any(|t| matches!(t.kind, K::Use));
                // The ordinary closer is unambiguous. A failing formatted
                // segment cannot expose the rest of the buffer as code.
                assert_eq!(visible, prefix.is_empty(), "{source:?}");
            }
        }
    }
}

#[test]
fn unterminated_literal_recovery_never_publishes_apparent_statements() {
    for prefix in ["", "r", "R", "f", "F", "Fr", "rF"] {
        for delimiter in DELIMITERS {
            let content = format!("{prefix}{delimiter}β\\{delimiter}\nuse hidden\n");
            let source = format!("# π\nlet prompt={content}");
            let error = lex("literal.u", &source).unwrap_err();
            let expected = if prefix.contains(['f', 'F']) {
                "unterminated formatted string"
            } else {
                "unterminated string"
            };
            assert_eq!(error.message, expected, "{source:?}");
            assert_eq!(error.span.offset(), source.len() - content.len());
            assert_eq!(error.span.len(), content.len());
            let tokens = lex_recovering(&source);
            assert!(!tokens.iter().any(|token| matches!(token.kind, K::Use)));
            assert!(matches!(tokens.last().unwrap().kind, K::Eof));
            let (program, diagnostics) = parse_recovering("literal.u", &source);
            assert!(!diagnostics.is_empty());
            assert!(
                !statements(&program)
                    .iter()
                    .any(|s| matches!(s, Stmt::Use { .. }))
            );
        }
    }
    for delimiter in DELIMITERS {
        let source = format!("{delimiter}text\\\nnext{delimiter}\nuse hidden");
        assert_eq!(
            lex("literal.u", &source).unwrap_err().message,
            "unterminated string"
        );
        assert!(
            !lex_recovering(&source)
                .iter()
                .any(|t| matches!(t.kind, K::Use))
        );
    }
}

#[test]
fn malformed_fields_and_incomplete_prefixes_stay_on_utf8_boundaries() {
    for (source, diagnostic, site) in [
        (
            "rf'''🦊\\}'''",
            "single closing brace in formatted string",
            "}",
        ),
        ("F'🦊{item", "unterminated interpolation field", "{item"),
        (
            "fr'''🦊{item:🦀'''",
            "unterminated interpolation field",
            ":🦀",
        ),
        (
            "Rf'🦊{item:.{n}f}'",
            "nested replacement fields are not supported",
            ":.",
        ),
        ("F'''{x}🍏", "unterminated formatted string", "F'''{x}🍏"),
        ("f'''🦊{x}🍏\\💬'''", "invalid string escape", "\\💬"),
    ] {
        let error = lex("literal.u", source).unwrap_err();
        assert_eq!(error.message, diagnostic, "{source:?}");
        let start = error.span.offset();
        assert_eq!(&source[start..start + error.span.len()], site);
    }
    let full = r##"RF'''💬\p{{β}}{f'☃{row["🧪"]:🔴<4}'}\w\r
⭐{F"""{nested = }"""}'''"##;
    parse("literal.u", full).unwrap();
    for (offset, _) in full.char_indices() {
        let partial = &full[..offset];
        let tokens = lex_recovering(partial);
        assert_eq!(tokens.last().unwrap().span, offset..offset);
        for token in tokens {
            assert!(
                partial.get(token.span.clone()).is_some(),
                "{partial:?}: {token:?}"
            );
            if token.kind != K::Eof {
                assert!(!token.span.is_empty(), "{partial:?}: {token:?}");
            }
        }
        for err in parse_recovering("literal.u", partial).1 {
            let start = err.span.offset();
            assert!(
                partial.get(start..start + err.span.len()).is_some(),
                "{partial:?}: {err:?}"
            );
        }
    }
}

#[test]
fn long_raw_runs_and_deep_mixed_formatted_strings_use_bounded_stack() {
    let count = 25000;
    let run = r"\p{{word}}# ' β ".repeat(count);
    let source = format!("Fr'''{run}'''");
    let parts = formatted(&source);
    assert!(matches!(&parts[..],[StringPart::Text(s)] if *s==r"\p{word}# ' β ".repeat(count)));
    let mut nested = String::new();
    let depth = 5000;
    for i in 0..depth {
        nested.push_str(FORMATTED[i % FORMATTED.len()]);
        nested.push_str(DELIMITERS[i % DELIMITERS.len()]);
        nested.push('{');
    }
    nested.push('3');
    for i in (0..depth).rev() {
        nested.push('}');
        nested.push_str(DELIMITERS[i % DELIMITERS.len()]);
    }
    assert_eq!(lex("deep.u", &nested).unwrap().len(), depth * 4 + 2);
    assert!(parse("deep.u", &nested).is_err());
    assert!(!parse_recovering("deep.u", &nested).1.is_empty());
}

#[test]
fn repeated_bad_escapes_keep_the_first_error_and_resume_after_the_triple_closer() {
    let run = r"\x\q\💋\n\'".repeat(20_000);
    let source = format!("'''ä\\💡{run}'''\nlet after=1");
    let tokens = lex_recovering(&source);
    assert!(matches!(&tokens[0].kind,K::Invalid(msg) if msg=="invalid string escape"));
    assert_eq!(&source[tokens[0].span.clone()], "\\💡");
    assert_eq!(tokens[1].kind, K::Newline);
    assert_eq!(tokens[2].kind, K::Let);
}
