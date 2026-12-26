use u_syntax::{ExprKind, Stmt, parse};

#[test]
fn qualified_functions_are_distinct_from_bound_members_and_named_arguments() {
    let source = "call(text.Label::width, fallback: str::len, read: label.width)";
    let program = parse("qualifiers.u", source).unwrap();
    let Stmt::Expr(expr) = &program.items[0] else {
        panic!()
    };
    let ExprKind::Call { args, .. } = &expr.kind else {
        panic!()
    };
    assert_eq!(args.len(), 3);
    for (i, (name, expected)) in [
        (None, "text.Label::width"),
        (Some("fallback"), "str::len"),
        (Some("read"), "label.width"),
    ]
    .into_iter()
    .enumerate()
    {
        let arg = &args[i];
        assert_eq!(arg.name.as_deref(), name);
        assert_eq!(&source[arg.value.span.clone()], expected);
        assert!(
            matches!(&arg.value.kind, ExprKind::Member { qualified, .. } if *qualified == (i < 2))
        );
    }
    for invalid in [
        "Array::len = other",
        "str::len++",
        "Counter::",
        "Counter: :bump(x)",
    ] {
        assert!(parse("bad.u", invalid).is_err(), "{invalid}");
    }
}

#[test]
fn variant_patterns_share_a_lookup_path_across_qualification_styles() {
    let source = "match result { api.Reply::Ok(x): x; api.Reply.Empty: 0; _: -1 }";
    let program = parse("patterns.u", source).unwrap();
    let Stmt::Expr(expr) = &program.items[0] else {
        panic!()
    };
    let ExprKind::Match { arms, .. } = &expr.kind else {
        panic!()
    };
    assert_eq!(arms[0].tag, "api.Reply.Ok");
    assert_eq!(arms[0].bindings, ["x"]);
    assert_eq!(&source[arms[0].span.clone()], "api.Reply::Ok(x): x");
    assert_eq!(arms[1].tag, "api.Reply.Empty");
    assert_eq!(arms[2].tag, "_");
    for bad in ["Reply::", "Reply::Ok::Extra", "Reply: :Ok"] {
        let input = format!("match result {{ {bad}: 1 }}");
        assert!(parse("malformed.u", &input).is_err(), "{input}");
    }
}

#[test]
fn double_colons_inside_subscripts_and_interpolations_keep_their_meaning() {
    for input in [
        "rows[::2]",
        "rows[::-1]",
        "rows[start::step]",
        "rows[i + offset::stride()]",
    ] {
        let program = parse("slice.u", input).unwrap();
        let Stmt::Expr(expr) = &program.items[0] else {
            panic!()
        };
        let ExprKind::Index { index, .. } = &expr.kind else {
            panic!()
        };
        assert!(matches!(
            index.kind,
            ExprKind::Slice {
                stop: None,
                step: Some(_),
                ..
            }
        ));
    }
    for input in [
        "rows[(Array::len(other))]",
        "rows[f(str::len)]",
        "rows[(Array::len(other))::step]",
        "[Option::Some(2), Option::None]",
        r#"f"{Array::len(xs)} {int::add(a, b):04} {n::>6}""#,
    ] {
        parse("qualified.u", input).unwrap();
    }
}
