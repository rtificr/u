use u_syntax::{BindingPattern, ExprKind, Spread, Stmt, parse, parse_recovering, statements};

#[test]
fn manager_groups_lower_to_nested_scopes_with_precise_source_ranges() {
    let text = r#"with (
    open("雪") as file,
    read(file) as (first, ...rest),
    guard(first, rest),
) { use local }
"#;
    let parsed = parse("managers.u", text).unwrap();
    let Stmt::Expr(first) = &parsed.items[0] else {
        panic!()
    };
    let mut expr = first;
    for (prefix, source, target) in [
        ("with (", r#"open("雪")"#, Some("file")),
        ("read(file)", "read(file)", Some("(first, ...rest)")),
        ("guard(", "guard(first, rest)", None),
    ] {
        assert!(text[expr.span.clone()].starts_with(prefix));
        assert_eq!(expr.span.end, text.trim_end().len());
        let ExprKind::With {
            manager,
            binding,
            body,
        } = &expr.kind
        else {
            panic!("{expr:?}")
        };
        assert_eq!(&text[manager.span.clone()], source);
        assert_eq!(
            binding
                .as_ref()
                .map(|pattern| &text[pattern.span().clone()]),
            target
        );
        expr = body;
    }
    assert_eq!(&text[expr.span.clone()], "{ use local }");
    assert_eq!(
        statements(&parsed)
            .iter()
            .filter(|s| matches!(s, Stmt::Use { .. }))
            .count(),
        1
    );
    parse("name.u", "with (one as x, two(x) as x): use_it(x)").unwrap();
    parse("one.u", "with (guard() as value,): value").unwrap();
    parse("one.u", "with (guard() as value): value").unwrap();
}

#[test]
fn ordinary_managers_keep_postfix_expressions_and_bare_tuple_bindings() {
    for value in [
        "(maker)(options)",
        "(a, b)[i]",
        "(factory).guard()",
        "(factory)\n.guard()",
        "(factory(name: \"(\"))",
        "model.with()",
    ] {
        let text = format!("with {value} as x, y {{ f(x, y) }}");
        let parsed = parse("ordinary.u", &text).unwrap();
        let Stmt::Expr(expr) = &parsed.items[0] else {
            panic!("{text}")
        };
        assert!(
            matches!(&expr.kind, ExprKind::With {
                binding: Some(BindingPattern::Tuple(items, _)), body, ..
            } if items.len() == 2 && matches!(body.kind, ExprKind::Block(_))),
            "{text}"
        );
    }
    parse("multiline.u", "with (f(\")\") as (a,b), g(a,b)) {}").unwrap();
}

#[test]
fn manager_groups_check_bindings_and_share_the_nesting_limit() {
    for source in [
        "with (a as, b) {}",
        "with (a as ...rest, b) {}",
        "with (a as (x, x), b) {}",
        "with (a as (x), b) {}",
        "with (a as x,, b) {}",
        "with (a as x b) {}",
        "with (a as x, b as y {}",
        "with (a as x, b as y)",
        "with (a as x, b as y) as z {}",
    ] {
        assert!(parse("bad.u", source).is_err(), "{source}");
        assert!(!parse_recovering("bad.u", source).1.is_empty(), "{source}");
    }
    let group = format!("with ({}last) {{}}", "guard(), ".repeat(1000));
    let err = parse("deep.u", &group).unwrap_err();
    assert!(err.message.contains("nesting"), "{err}");
    assert!(err.span.offset() < 500);
    let nested = format!("{}x{}", "with (".repeat(1000), " as n, m) {}".repeat(1000));
    assert!(
        parse("deep.u", &nested)
            .unwrap_err()
            .message
            .contains("nesting")
    );
    let incomplete = "with (one() as x,\n".repeat(1000) + "let intact = 12";
    let (_, errors) = parse_recovering("editing.u", &incomplete);
    assert!(!errors.is_empty() && errors.len() <= 65);
}

#[test]
fn rest_patterns_track_the_marker_and_name_at_each_level() {
    let text = r#"let first, ...outer, (a, ... inner, b) = values
const ...lead, end = values
let (...all,) = values
for ..._, sample in rows { print(sample) }
with manager as first, ...tail { print(tail) }
[tail for _, ...tail in rows]
{k:v for k, ...v in rows}
(x for ...x, _ in rows)
"#;
    let program = parse("pattern.u", text).unwrap();
    let Stmt::Unpack {
        pattern: BindingPattern::Tuple(items, span),
        ..
    } = &program.items[0]
    else {
        panic!()
    };
    assert_eq!(&text[span.clone()], "first, ...outer, (a, ... inner, b)");
    let BindingPattern::Tuple(nested, _) = &items[2] else {
        panic!()
    };
    for (item, raw, identifier) in [
        (&items[1], "...outer", "outer"),
        (&nested[1], "... inner", "inner"),
    ] {
        let BindingPattern::Rest {
            name, name_span, ..
        } = item
        else {
            panic!()
        };
        assert_eq!(&text[item.span().clone()], raw);
        assert_eq!(&text[name_span.clone()], identifier);
        assert_eq!(name, identifier);
    }
    for text in [
        "let ...a = data",
        "let (...a) = data",
        "for ...xs in rows {}",
        "let a, *rest = data",
        "let a, ...(b,c) = data",
        "let a, ... = data",
        "let a, ...:b = data",
        "let a, . . .b = data",
        "let a,...b:int = data",
        "let a, ...a = data",
        "let (a, ...b), b = data",
        "let a, ...b, ...c = data",
        "let (..._, ..._) = data",
        "with ctx as (a,...b,...c) {}",
        "[v for ...a, ...v in rows]",
    ] {
        assert!(parse("invalid.u", text).is_err(), "{text}");
    }
    let text = "let (...a, b, ...c) = values";
    let error = parse("repeat.u", text).unwrap_err();
    assert!(error.message.contains("only one rest"));
    assert_eq!(error.span.offset(), text.rfind("...").unwrap());
}

#[test]
fn patterns_keep_exact_byte_ranges_and_unambiguous_labels() {
    let text = r#"let (first, (_, last)) = batch
for i, (x, y) in batches { use local }
model.class(...items, with: true, ...: config)
"#;
    let parsed = parse("batch.u", text).unwrap();
    let Stmt::Unpack {
        pattern: BindingPattern::Tuple(parts, range),
        ..
    } = &parsed.items[0]
    else {
        panic!()
    };
    assert_eq!(&text[range.clone()], "(first, (_, last))");
    assert_eq!(&text[parts[1].span().clone()], "(_, last)");
    let Stmt::Expr(expr) = &parsed.items[2] else {
        panic!()
    };
    let ExprKind::Call { callee, args } = &expr.kind else {
        panic!()
    };
    assert!(matches!(&callee.kind,ExprKind::Member {name,..} if name=="class"));
    assert_eq!(args[0].spread, Some(Spread::Positional));
    assert_eq!(args[1].name.as_deref(), Some("with"));
    assert_eq!(args[2].spread, Some(Spread::Keyword));
    assert_eq!(&text[args[2].span.clone()], "...: config");
    assert_eq!(
        statements(&parsed)
            .iter()
            .filter(|s| matches!(s, Stmt::Use { .. }))
            .count(),
        1
    );
}

#[test]
fn optional_parameters_and_comprehensions_are_walked_without_execution() {
    let text = r#"fn calc(n:int = if true {use one; 1} else: 0) -> [int] {
    with mgr as (a,b) { use two }
    [if true {use three; x+y} else: 0
        for x in (if true {use four; [n]} else: [])
        if (if true {use five; true} else: false)
        for y in [0,1] if y >= x if y < 8]
}"#;
    let parsed = parse("imports.u", text).unwrap();
    assert_eq!(
        statements(&parsed)
            .iter()
            .filter(|s| matches!(s, Stmt::Use { .. }))
            .count(),
        5
    );
    let Stmt::Def { params, .. } = &parsed.items[0] else {
        panic!()
    };
    assert!(params[0].default.is_some());
}

#[test]
fn assignment_operators_and_prefix_stars_retain_their_own_meaning() {
    for operator in ["+=", "-=", "*=", "**=", "/=", "%=", "@="] {
        let parsed = parse("ops.u", &format!("a[i()] {operator} x +\n 2 * y")).unwrap();
        let Stmt::Expr(expr) = &parsed.items[0] else {
            panic!()
        };
        assert!(
            matches!(&expr.kind,ExprKind::CompoundAssign{target,value,..}
            if matches!(target.kind,ExprKind::Index{..}) && matches!(value.kind,ExprKind::Binary{..}))
        );
    }
    let parsed = parse("refs.u", "f(*a, **b)").unwrap();
    let Stmt::Expr(expr) = &parsed.items[0] else {
        panic!()
    };
    let ExprKind::Call { args, .. } = &expr.kind else {
        panic!()
    };
    assert!(
        args.iter()
            .all(|a| a.spread.is_none() && matches!(a.value.kind, ExprKind::Unary { .. }))
    );
}

#[test]
fn invalid_patterns_defaults_and_expansions_stop_before_evaluation() {
    for source in [
        "let (x) = items",
        "let (x,(y,x)) = row",
        "for (x,x) in rows: x",
        "let () = values",
        "pub const (a,b) = pair",
        "@wrap let (a,b)=pair",
        "fn f(x:int=1, b:int): b",
        "let f = |x:int=1| x",
        "fn f(x:int = ): x",
        "1 += 2",
        "f(. . .xs)",
        "f(...:)",
        "f(..args)",
        "with mgr as { x }",
        "[x for x in ]",
        "[x for x in xs if ]",
        "let class = 1",
    ] {
        assert!(parse("bad.u", source).is_err(), "{source}");
        let (_, errors) = parse_recovering("bad.u", source);
        assert!(!errors.is_empty(), "{source}");
    }
    let nest = format!("let {}x{} = input", "(".repeat(1000), ",)".repeat(1000));
    let clauses = format!("[x{}]", " for x in data".repeat(1000));
    for text in [nest, clauses] {
        assert!(
            parse("deep.u", &text)
                .unwrap_err()
                .message
                .contains("nesting")
        );
    }
}

#[test]
fn incomplete_inputs_remain_recoverable_at_every_character_boundary() {
    let text = "fn f(x: int=3) {\nwith guard() as (x, y) {\nfor a, b in data {\nif a: continue\nb[i()] += f(...xs, ...:kwargs)\n}\n}\n}\nlet names=[\"🍏\" for (a, b) in data if a > 1]\n";
    for (i, _) in text.char_indices() {
        let (_, errors) = parse_recovering("edit.u", &text[..i]);
        assert!(errors.len() <= 65);
    }
}

#[test]
fn ellipsis_is_a_complete_key_and_a_leading_dot_continues_members() {
    let text = "x\n .reshape(1,-1) # note\n .class[..., (), -1:]\n[42]";
    let parsed = parse("tensor.u", text).unwrap();
    assert_eq!(parsed.items.len(), 2);
    let Stmt::Expr(expr) = &parsed.items[0] else {
        panic!()
    };
    let ExprKind::Index { target, index } = &expr.kind else {
        panic!()
    };
    assert_eq!(
        &text[target.span.clone()],
        "x\n .reshape(1,-1) # note\n .class"
    );
    let ExprKind::Tuple(parts) = &index.kind else {
        panic!()
    };
    assert_eq!(parts.len(), 3);
    assert!(matches!(parts[0].kind, ExprKind::Ellipsis));
    assert_eq!(&text[parts[0].span.clone()], "...");
    assert!(matches!(parts[1].kind, ExprKind::Tuple(ref items) if items.is_empty()));
    assert!(matches!(parts[2].kind, ExprKind::Slice { .. }));
    for source in [
        "...", "x[. . .]", "x[..]", "x[...:]", "x[...+1]", "x;\n.f()", "f(...)",
    ] {
        assert!(parse("bad.u", source).is_err(), "{source}");
    }
    parse("tensor.u", "x[...]\nx[...,]\nx[1, ..., ::2] = 0").unwrap();
}

#[test]
fn generator_and_dictionary_inputs_are_walked_including_lazy_keys_and_values() {
    let text = r#"
let counts = {if true {use a; k} else: k: if true {use b; v} else: v
              for (k,v) in (if true {use c; rows} else: []) if (if true {use d; true} else: false)}
let stream = (if true {use e; n} else: 0 for n in input)
take(x for x in stream if x > 1)
take((x for x in stream), limit: 3)
"#;
    let parsed = parse("generators.u", text).unwrap();
    assert_eq!(
        statements(&parsed)
            .iter()
            .filter(|s| matches!(s, Stmt::Use { .. }))
            .count(),
        5
    );
    let Stmt::Expr(call) = &parsed.items[2] else {
        panic!()
    };
    let ExprKind::Call { args, .. } = &call.kind else {
        panic!()
    };
    assert_eq!(&text[args[0].span.clone()], "x for x in stream if x > 1");
    assert!(matches!(
        args[0].value.kind,
        ExprKind::Comprehension {
            kind: u_syntax::ComprehensionKind::Generator,
            ..
        }
    ));
    for source in [
        "f(x for x in xs, 1)",
        "f(1, x for x in xs)",
        "f(items: x for x in xs)",
        "(x for x in xs,)",
        "f(...x for x in xs)",
        "{k:v, i:j for i,j in xs}",
        "{k:v for k in}",
        "(x for x in xs if)",
    ] {
        assert!(parse("bad.u", source).is_err(), "{source}");
    }
}

#[test]
fn interpolation_keeps_utf8_byte_offsets_and_unmodified_debug_text() {
    use u_syntax::StringPart;
    let text = r#"f"💡\n{{{ row["loss"] = :.4f}}} {f"{batch[0,1:]}"}""#;
    let parsed = parse("metrics.u", text).unwrap();
    let Stmt::Expr(expr) = &parsed.items[0] else {
        panic!()
    };
    let ExprKind::Interpolated(parts) = &expr.kind else {
        panic!()
    };
    assert_eq!(&text[expr.span.clone()], text);
    assert_eq!(parts.len(), 5);
    assert!(matches!(&parts[0], StringPart::Text(t) if t == "💡\n{"));
    assert!(matches!(&parts[1], StringPart::Text(t) if t == " row[\"loss\"] = "));
    let StringPart::Field {
        expr,
        format,
        format_span: Some(spec),
    } = &parts[2]
    else {
        panic!()
    };
    assert_eq!(&text[expr.span.clone()], r#"row["loss"]"#);
    assert_eq!(format, ".4f");
    assert_eq!(&text[spec.clone()], format);
    assert!(matches!(&parts[3], StringPart::Text(t) if t == "} "));
    let StringPart::Field {
        expr,
        format_span: None,
        ..
    } = &parts[4]
    else {
        panic!()
    };
    assert!(matches!(expr.kind, ExprKind::Interpolated(_)));
    assert_eq!(&text[expr.span.clone()], r#"f"{batch[0,1:]}""#);
}

#[test]
fn interpolation_only_walks_executable_expressions() {
    let text = r##"f"use skipped
{call(a: {"b": "}"}, x: "use skipped_again")}
{if true { use actual; 42 } else { 0 }} {
     # } use never
     f"{1==2}"
}"
"##;
    let parsed = parse("log.u", text).unwrap();
    assert_eq!(
        statements(&parsed)
            .iter()
            .filter(|s| matches!(s, Stmt::Use { .. }))
            .count(),
        1
    );
    for prefix in [
        r#"f"unterminated"#,
        r#"f"}"#,
        r#"f"{n:broken"#,
        r#"f"{n:{"#,
        r#"f"\j"#,
    ] {
        let src = format!("{prefix}\nuse hidden\n");
        let (p, errors) = parse_recovering("log.u", &src);
        assert!(!errors.is_empty());
        assert!(
            !statements(&p).iter().any(|s| matches!(s, Stmt::Use { .. })),
            "{prefix}"
        );
    }
}

#[test]
fn incomplete_interpolation_is_bounded_and_does_not_split_scalars() {
    for text in [
        r#"f"{}""#,
        r#"f"{a:{b}}""#,
        r#"f"{1+}""#,
        r#"f"{{}""#,
        r#"f"\😀""#,
        r#"f"{=3}""#,
        r#"f"{n=👁}""#,
        r#"f"{1"#,
        r#"f"{n:💧""#,
    ] {
        assert!(parse("log.u", text).is_err(), "{text}");
    }
    let text = r#"f"✨{{ {f"{batch[0,1:].mean():.1%}"} }}\n{4+6=}""#;
    parse("log.u", text).unwrap();
    for (cut, _) in text.char_indices().skip(2) {
        let partial = &text[..cut];
        assert!(parse("log.u", partial).is_err(), "{partial}");
        let (_, errors) = parse_recovering("log.u", partial);
        assert!(!errors.is_empty(), "{partial}");
        for e in errors {
            assert!(
                partial
                    .get(e.span.offset()..e.span.offset() + e.span.len())
                    .is_some(),
                "{partial}: {e:?}"
            );
        }
    }
    let deep = format!("{}0{}", r#"f"{"#.repeat(5000), r#"}""#.repeat(5000));
    assert!(parse("deep.u", &deep).is_err());
    assert!(!parse_recovering("deep.u", &deep).1.is_empty());
}

#[test]
fn keyword_validation_has_the_same_location_on_short_and_long_calls() {
    use u_syntax::validate_argument_labels;
    for width in [0, 1, 2, 3, 7, 8, 9, 10, 64] {
        let names = (0..width).map(|i| format!("p{i}: {i}")).collect::<Vec<_>>();
        let text = format!("run({})", names.join(", "));
        let mut program = parse("labels.u", &text).unwrap();
        let Stmt::Expr(expr) = &mut program.items[0] else {
            panic!()
        };
        let ExprKind::Call { args, .. } = &mut expr.kind else {
            panic!()
        };
        assert_eq!(validate_argument_labels(args), Ok(()));
        if width < 2 {
            continue;
        }
        let last = args.last().unwrap().span.clone();
        for i in 0..width - 1 {
            args[width - 1].name = args[i].name.clone();
            let (at, message) = validate_argument_labels(args).unwrap_err();
            assert_eq!(at, last);
            assert_eq!(message, format!("duplicate named argument `p{i}`"));
        }
        args[width - 1].name = None;
        for spread in [None, Some(Spread::Positional)] {
            args[width - 1].spread = spread;
            let (at, message) = validate_argument_labels(args).unwrap_err();
            assert_eq!(at, last);
            assert!(message.contains("precede named arguments"));
        }
        args[width - 1].spread = Some(Spread::Keyword);
        assert_eq!(validate_argument_labels(args), Ok(()));
    }
}
