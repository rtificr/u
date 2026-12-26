use u_syntax::{
    BinaryOp, Expr, ExprKind, InterfaceItem, Stmt, TokenKind, TypeExprKind, UnaryOp,
    generator_body_errors, lex, parse, parse_interface, parse_recovering, parse_type_expr,
    statements, validate_generator_body,
};

fn expression(text: &str) -> Expr {
    let mut p = parse("case.u", text).unwrap();
    assert_eq!(p.items.len(), 1);
    let Stmt::Expr(value) = p.items.remove(0) else {
        panic!("expected expression")
    };
    value
}

fn generator_body(body: &str) -> Expr {
    let text = format!("fn* samples() -> Iterator<any> {{ {body} }}");
    let mut program = parse("samples.u", &text).unwrap_or_else(|err| panic!("{text}: {err}"));
    let Stmt::Def { body, .. } = program.items.remove(0) else {
        panic!("expected a function");
    };
    body
}

#[test]
fn generator_statements_retain_value_shape_spans_and_nested_imports() {
    let text = r#"
pub fn* samples<T>(rows:Iterator<T>) -> Iterator<any> {
    yield
    yield x,
        y
    yield from rows
    yield if true { use data; 4 } else { 5 }
    return
}
"#;
    let program = parse("samples.u", text).unwrap();
    let Stmt::Def {
        body, public: true, ..
    } = &program.items[0]
    else {
        panic!()
    };
    validate_generator_body(body).unwrap();
    assert!(text[body.span.clone()].starts_with('{'));
    let ExprKind::GeneratorBody(items) = &body.kind else {
        panic!()
    };
    assert!(
        matches!(&items[0], Stmt::Yield { value: None, delegated: false, span } if &text[span.clone()] == "yield")
    );
    assert!(matches!(&items[1], Stmt::Yield {
        value: Some(Expr { kind: ExprKind::Tuple(values), .. }), delegated: false, ..
    } if values.len()==2));
    assert!(
        matches!(&items[2], Stmt::Yield { value: Some(source), delegated: true, span }
        if &text[span.clone()] == "yield from rows" && &text[source.span.clone()] == "rows")
    );
    assert!(matches!(items[4], Stmt::Return { value: None, .. }));
    assert!(
        statements(&program)
            .iter()
            .any(|stmt| matches!(stmt, Stmt::Use { .. }))
    );
}

#[test]
fn yield_is_contextual_and_nested_functions_keep_their_own_kind() {
    let source = r#"
fn yield(from:int)->int:from
let from=3
yield(from)
let names=object.yield(from:1, yield:2)
fn* outer()->Iterator<int> {
    fn inner()->int { yield(9); return 2 }
    let closure=|| { yield(8); return 1 }
    fn* nested()->Iterator<int> { yield 4 }
    yield (from)
    yield yield(3)
    yield from nested()
}
yield(6)
"#;
    let program = parse("nested.u", source).unwrap();
    let Stmt::Def { body, .. } = &program.items[4] else {
        panic!()
    };
    validate_generator_body(body).unwrap();
    assert_eq!(
        statements(&program)
            .iter()
            .filter(|s| matches!(s, Stmt::Yield { .. }))
            .count(),
        4
    );
    assert!(matches!(
        program.items.last(),
        Some(Stmt::Expr(Expr {
            kind: ExprKind::Call { .. },
            ..
        }))
    ));
}

#[test]
fn generators_use_brace_bodies_and_ordinary_interface_signatures() {
    let source = r#"
class Batch { fn* rows()->Iterator<int> { yield 1 } }
enum State { Ready fn* rows()->Iterator<int> { yield 2 } }
impl Iterable<int> for Batch { fn* iter()->Iterator<int> { yield 3 } }
impl fn*(start:int=4)->Iterator<int> for Batch { yield start }
fn* empty()->Iterator<int> {}
"#;
    let program = parse("forms.u", source).unwrap();
    let bodies: Vec<_> = statements(&program)
        .into_iter()
        .filter_map(|stmt| match stmt {
            Stmt::Def { body, .. } => Some(body),
            Stmt::Impl {
                callable: Some(callable),
                ..
            } => Some(&callable.body),
            _ => None,
        })
        .collect();
    assert_eq!(bodies.len(), 5);
    for body in bodies {
        validate_generator_body(body).unwrap();
    }
    for bad in [
        "fn* f()->Iterator<int>:range(3)",
        "impl fn*()->Iterator<int> for Batch:range(3)",
        "fn* f()->Iterator<int> { yield from }",
        "fn* f()->Iterator<int> { yield from; return }",
        "fn* f()->Iterator<int> { yield x, }",
        "@lang(\"f\") fn* f()->Iterator<int> {}",
    ] {
        assert!(parse("forms.u", bad).is_err(), "{bad}");
    }
    parse_interface("forms.ui", "module forms\nfn samples()->Iterator<int>").unwrap();
    assert!(parse_interface("forms.ui", "module forms\nfn* samples()->Iterator<int>").is_err());
    let incomplete = "fn* rows()->Iterator<int> { yield from }";
    let error = parse("forms.u", incomplete).unwrap_err();
    let start = error.span.offset();
    assert_eq!(&incomplete[start..start + error.span.len()], "yield from");
}

#[test]
fn suspension_follows_statement_control_flow_and_never_crosses_cleanup_or_operands() {
    validate_generator_body(&generator_body(
        r#"
        for x in range(4) {
            if x==0 { continue } else { yield x }
            while false { yield from range(x); break }
            match Some(x) { Some(y) { yield y } None { return } }
        }
        try { work() } except { return } finally { cleanup() }
        with manager { fn* nested()->Iterator<int> { yield 1 } }
    "#,
    ))
    .unwrap();
    for context in [
        "try { yield 1 } except { 0 }",
        "try { 0 } except { yield 1 }",
        "try { 0 } finally { yield 1 }",
        "with mgr { if true { yield 1 } }",
        "let x=if true { yield 1; 2 } else { 4 }",
        "f(if true { yield 1; 2 } else { 4 })",
        "yield if true { yield 1; 2 } else { 4 }",
        "if (if true { yield 1; true } else { false }) { return }",
        "[if true { yield 1; 2 } else { 4 } for x in xs]",
        "(if true { yield 1; 2 } else { 4 } for x in xs)",
        "let f=xs[if true { yield 1; 2 } else { 4 }:]",
        "let f={0:if true { yield 1; 2 } else { 4 }}",
        "let f=0 < (if true { yield 1; 2 } else { 4 }) < 3",
        "let f=if true { while true { yield 1 }; 2 } else { 4 }",
        r#"let s=f"{if true { yield 1; 2 } else { 4 }}""#,
        "for x in (if true { yield 1; xs } else { xs }) { return }",
    ] {
        let (span, message) = validate_generator_body(&generator_body(context)).unwrap_err();
        let text = format!("fn* samples() -> Iterator<any> {{ {context} }}");
        assert_eq!(&text[span], "yield 1", "{context}");
        assert!(message.contains("cannot yield"), "{context}: {message}");
    }
    for context in [
        "return 1",
        "if true {return ()}",
        "try {return 1} finally { f() }",
    ] {
        let (_, message) = validate_generator_body(&generator_body(context)).unwrap_err();
        assert!(
            message.contains("cannot return a value"),
            "{context}: {message}"
        );
    }
}

#[test]
fn structural_diagnostics_resume_in_source_order_with_separate_nested_generators() {
    let text = r#"fn* rows()->Iterator<int> {
        try { yield 1 } except { yield 2 }
        fn* nested()->Iterator<int> { return 99 }
        let f=|x| { return x }
        yield if true { yield 3; 4 } else:5
        return (if false { yield 6; 7 } else:8)
    }"#;
    let program = parse("rows.u", text).unwrap();
    let Stmt::Def { body, .. } = &program.items[0] else {
        panic!()
    };
    let mut errors = generator_body_errors(body);
    let first = errors.next().unwrap();
    assert_eq!(first, validate_generator_body(body).unwrap_err());
    assert_eq!(&text[first.0], "yield 1");
    for (site, reason) in [
        ("yield 2", "inside try"),
        ("yield 3", "inside an expression"),
        ("return (if false { yield 6; 7 } else:8)", "cannot return"),
        ("yield 6", "inside an expression"),
    ] {
        let (span, message) = errors.next().unwrap();
        assert_eq!(&text[span], site);
        assert!(message.contains(reason), "{site}: {message}");
    }
    assert_eq!(errors.next(), None);
    let Stmt::Def { body, .. } = statements(&program)[4] else {
        panic!()
    };
    let (span, _) = validate_generator_body(body).unwrap_err();
    assert_eq!(&text[span], "return 99");
    assert_eq!(generator_body_errors(&expression("42")).count(), 1);
}

#[test]
fn unchecked_generator_trees_cannot_hide_invalid_delegation_or_lambda_yields() {
    let mut body = generator_body("yield");
    let ExprKind::GeneratorBody(items) = &mut body.kind else {
        panic!()
    };
    let Stmt::Yield { delegated, .. } = &mut items[0] else {
        panic!()
    };
    *delegated = true;
    assert!(
        validate_generator_body(&body)
            .unwrap_err()
            .1
            .contains("iterable")
    );
    let mut body = generator_body("let f=|x| {return 1}");
    let ExprKind::GeneratorBody(items) = &mut body.kind else {
        panic!()
    };
    let Stmt::Let {
        value:
            Expr {
                kind: ExprKind::Lambda { body: inner, .. },
                ..
            },
        ..
    } = &mut items[0]
    else {
        panic!()
    };
    let ExprKind::Block(statements) = &mut inner.kind else {
        panic!()
    };
    statements[0] = Stmt::Yield {
        value: None,
        delegated: false,
        span: 7..12,
    };
    assert_eq!(validate_generator_body(&body).unwrap_err().0, 7..12);
    let mut body = generator_body("let f=|x|x");
    let ExprKind::GeneratorBody(items) = &mut body.kind else {
        panic!()
    };
    let Stmt::Let { value, .. } = &mut items[0] else {
        panic!()
    };
    let ExprKind::Lambda { params, .. } = &mut value.kind else {
        panic!()
    };
    params[0].default = Some(Box::new(Expr {
        kind: ExprKind::Block(vec![Stmt::Yield {
            value: None,
            delegated: false,
            span: 7..12,
        }]),
        span: 6..13,
    }));
    assert_eq!(validate_generator_body(&body).unwrap_err().0, 7..12);
}

#[test]
fn recovery_restores_the_enclosing_yield_context_after_a_broken_function() {
    let text = "fn* outer()->Iterator<int> { fn bad():1+; yield 4 }\nyield(5)";
    let (p, errors) = parse_recovering("draft.u", text);
    assert_eq!(errors.len(), 1);
    assert!(matches!(statements(&p)[1], Stmt::Yield { .. }));
    assert!(matches!(
        p.items.last(),
        Some(Stmt::Expr(Expr {
            kind: ExprKind::Call { .. },
            ..
        }))
    ));
}

#[test]
fn truncated_generator_reports_each_incomplete_site_once() {
    let text = "fn* outer()->Iterator<int> { for n in ids { if n>0 { yield from";
    let (_, errors) = parse_recovering("draft.u", text);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].message, "yield from requires an iterable");
    assert_eq!(errors[0].span.offset(), text.find("yield").unwrap());
    assert_eq!(errors[1].span.offset(), text.len());
    assert!(errors[1].message.contains("close block"));

    // Independent errors on separate lines still have separate diagnostics.
    let text = "fn* items()->Iterator<int> { yield from\nyield from; yield 3 }";
    let (p, errors) = parse_recovering("draft.u", text);
    assert_eq!(errors.len(), 2);
    assert_ne!(errors[0].span, errors[1].span);
    assert!(
        matches!(statements(&p)[1], Stmt::Yield { span, .. } if &text[span.clone()] == "yield 3")
    );
}

#[test]
fn invalid_generator_return_span_covers_the_grouped_value() {
    let text = "fn* items()->Iterator<int> { yield (1); return ((2)) }";
    let program = parse("return.u", text).unwrap();
    let Stmt::Def { body, .. } = &program.items[0] else {
        panic!()
    };
    let (span, message) = validate_generator_body(body).unwrap_err();
    assert!(message.contains("cannot return a value"));
    assert_eq!(&text[span], "return ((2))");
}

#[test]
fn every_generator_prefix_supports_editor_recovery() {
    let text = "pub fn* rows<T>(source:Iterator<T>)->Iterator<(int,T)> {\nfn* tail()->Iterator<int>{ yield from range(3) }\nfor i,x in enumerate(source) { yield i, x }\nreturn\n}\nyield(1)";
    parse("draft.u", text).unwrap();
    for end in 0..text.len() {
        let source = &text[..end];
        let (tree, _) = parse_recovering("draft.u", source);
        for stmt in statements(&tree) {
            if let Stmt::Yield { span, .. } = stmt {
                assert!(source[span.clone()].starts_with("yield"));
            }
        }
    }
}

#[test]
fn minimum_integer_requires_negation_before_power_or_postfix_operators() {
    for digits in ["9223372036854775808", "9_223_372_036_854_775_808"] {
        for template in [
            "-N ** 0",
            "-N**-1",
            "- N ** 1.0",
            "2.0 ** -N ** 0",
            "-( -N ** 2 )",
            "-N.pow(0)",
            "-N\n  .pow(0)",
            "-N[0]",
            "-N()",
            r#"f"猫 → {-N ** 0}""#,
        ] {
            let text = template.replace('N', digits);
            let error = parse("boundary.u", &text).unwrap_err();
            let start = error.span.offset();
            assert_eq!(&text[start..start + error.span.len()], digits, "{text}");
            assert!(error.message.contains("outside the signed 64-bit range"));
            assert!(error.message.contains("(-9223372036854775808)"));
            let (_, errors) = parse_recovering("boundary.u", &text);
            assert_eq!(errors.len(), 1, "{text}: {errors:?}");
            assert_eq!(errors[0].span, error.span, "{text}");
            assert_eq!(errors[0].message, error.message, "{text}");
        }

        for template in [
            "(-N) ** 0",
            "(-N).pow(0)",
            "2.0 ** -N",
            "2.0 ** (-N) ** 0",
            "-N * 1",
            "enum Edge:int { -N: Bottom }",
            "-N\n...head,tail=xs",
            "-N\n[0]",
            "-N\n(0)",
        ] {
            let text = template.replace('N', digits);
            let strict = parse("boundary.u", &text).unwrap();
            let (recovered, errors) = parse_recovering("boundary.u", &text);
            assert!(errors.is_empty(), "{text}: {errors:?}");
            assert_eq!(strict, recovered, "{text}");
        }
    }
}

#[test]
fn boundary_diagnostics_preserve_following_statements_in_editor_snapshots() {
    let text = "let bad=-9223372036854775808\n.pow(0)\n.neg()\n...head,tail=xs\nlet next=2";
    let (tree, errors) = parse_recovering("boundary.u", text);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        matches!(&tree.items[..], [Stmt::UnpackAssign { .. }, Stmt::Let { name, .. }] if name == "next")
    );
    let text = "-9223372036854775808**0;\n.pow(0)";
    let (_, errors) = parse_recovering("boundary.u", text);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[1].span.offset(), text.find('.').unwrap());
}

#[test]
fn signed_magnitudes_finite_exponents_and_escape_diagnostics() {
    assert!(matches!(
        expression("-9223372036854775808").kind,
        ExprKind::Int(i64::MIN)
    ));
    assert!(matches!(
        expression("9223372036854775807").kind,
        ExprKind::Int(i64::MAX)
    ));
    for source in [
        "9223372036854775808",
        "-9223372036854775809",
        "0 - 9223372036854775808",
        "12345678901234567890123456789",
        "1.0e999",
        "1e999",
        "1e",
        "2.3e+",
    ] {
        assert!(parse("test.u", source).is_err(), "{source}");
    }
    for source in ["1e3", "1.0E+3", "10000e-1"] {
        assert!(matches!(expression(source).kind, ExprKind::Float(1000.0)));
    }
    let source = "print(\"©\\q\")";
    let error = parse("test.u", source).unwrap_err();
    assert_eq!(
        &source[error.span.offset()..error.span.offset() + error.span.len()],
        "\\q"
    );
    let source = "let 42 = true";
    let error = parse("test.u", source).unwrap_err();
    assert_eq!((error.span.offset(), error.span.len()), (4, 2));
}

#[test]
fn statement_boundaries_and_lookahead_preserve_following_expressions() {
    for next in ["-2", "[0]", "(x)"] {
        for separator in ["\n", ";"] {
            let p = parse("test.u", &format!("let x = if true: 7{separator}{next}")).unwrap();
            assert_eq!(p.items.len(), 2, "{separator:?} before {next}");
            let Stmt::Let { value, .. } = &p.items[0] else {
                panic!()
            };
            assert!(matches!(
                value.kind,
                ExprKind::If {
                    else_branch: None,
                    ..
                }
            ));
        }
    }
    assert!(matches!(
        expression("if false: 1\nelse: 2").kind,
        ExprKind::If {
            else_branch: Some(_),
            ..
        }
    ));
    for bad in [
        "let x = 1 2",
        "value.mi  ssing()",
        "pub pub let a = 1",
        "1suffix",
        "fn f(){ x y }",
    ] {
        assert!(parse("test.u", bad).is_err(), "{bad}");
    }
    parse(
        "compact.u",
        "class Score { let n=0 fn init(n:int){ self.n=n } }",
    )
    .unwrap();
    parse(
        "layout.u",
        "fn f(\n n: int,\n) -> [int] { [\n n,\n] }\nf(\n 3,\n)",
    )
    .unwrap();
}

#[test]
fn annotation_trees_retain_spans_owners_labels_and_type_arguments() {
    let source = "class Box<Item> { let n: Option<Item>=None }\ninterface Mapper<T> { fn map<U>(f: fn(T)->U)->Result<U,str> }\nimpl Mapper<int> for Box<Item> {}";
    let p = parse("case.u", source).unwrap();
    assert!(matches!(&p.items[0],Stmt::Class {type_params,..} if type_params==&["Item"]));
    let Stmt::Interface {
        type_params,
        methods,
        ..
    } = &p.items[1]
    else {
        panic!()
    };
    assert_eq!(type_params, &["T"]);
    assert_eq!(methods[0].type_params, ["U"]);
    assert_eq!(methods[0].params, [("f".into(), "fn(T) -> U".into())]);
    assert!(
        matches!(&p.items[2],Stmt::Impl {interface_args, target_args,..} if interface_args==&["int"] && target_args==&["Item"])
    );
    assert_eq!(&source[p.annotations[0].span.clone()], "Option<Item>");
    let tree =
        parse_type_expr("fn((int, str), [Box<(str,)>]) -> &dict<str, fn(int)->bool>").unwrap();
    assert_eq!(
        tree.to_string(),
        "fn((int,str),[Box<(str,)>]) -> &dict<str,fn(int) -> bool>"
    );
    assert!(matches!(tree.kind,TypeExprKind::Function(ref args,_) if args.len()==2));
    for bad in [
        "class C<42> {}",
        "fn f<A,A>() {}",
        "fn f(x:int,x:str) {}",
        "class C<> {}",
        "class C<T + U> {}",
        "interface I<,> {}",
        "impl Foo<123> for X {}",
    ] {
        assert!(parse("bad.u", bad).is_err(), "{bad}");
    }
}

#[test]
fn nested_references_round_trip_without_forming_logical_and() {
    for canonical in ["&int", "& &int", "fn(& &int,[& & &str]) -> & &bool"] {
        let tree = parse_type_expr(canonical).unwrap();
        let rendered = tree.to_string();
        assert_eq!(rendered, canonical);
        assert_eq!(parse_type_expr(&rendered).unwrap(), tree);
    }
    assert!(matches!(
        expression("a&&b").kind,
        ExprKind::Binary {
            op: BinaryOp::And,
            ..
        }
    ));
}

#[test]
fn interfaces_share_the_type_grammar_and_do_not_discard_fields() {
    let source = "module pkg.api\nclass Box<T> {\n const v: T\n fn pair(x: (int, int)) -> (T, str)\n}\nfn flatten<T>(f: fn(T)->[T]) -> Box<T>";
    let i = parse_interface("api.ui", source).unwrap();
    assert_eq!(&source[i.module_span.clone()], "pkg.api");
    let InterfaceItem::Class {
        fields,
        methods,
        type_params,
        span,
        ..
    } = &i.items[0]
    else {
        panic!()
    };
    assert_eq!(fields, &[("v".into(), "T".into(), true)]);
    assert_eq!(type_params, &["T"]);
    assert_eq!(methods[0].params, [("x".into(), "(int,int)".into())]);
    assert_eq!(
        &source[span.clone()],
        "class Box<T> {\n const v: T\n fn pair(x: (int, int)) -> (T, str)\n}"
    );
    for bad in [
        "module pkg\nclass Box { let value: int",
        "module pkg\nclass Box { let }",
        "module pkg\nlet bad: int extra",
        "module pkg\nfn f(class: int)",
        "module pkg\nlet x: int\nlet x: str",
        "module pkg\nclass C { fn x()\nlet x: int }",
    ] {
        assert!(parse_interface("bad.ui", bad).is_err(), "{bad}");
    }
}

#[test]
fn multidimensional_subscripts_lower_to_tuples_and_keep_omitted_slice_bounds() {
    let ExprKind::Index { index, .. } = expression("samples[0, :, 1:3, ::-1,]").kind else {
        panic!()
    };
    let ExprKind::Tuple(indices) = index.kind else {
        panic!()
    };
    assert_eq!(indices.len(), 4);
    assert!(matches!(indices[0].kind, ExprKind::Int(0)));
    assert!(matches!(
        indices[1].kind,
        ExprKind::Slice {
            start: None,
            stop: None,
            step: None
        }
    ));
    assert!(matches!(
        indices[2].kind,
        ExprKind::Slice {
            start: Some(_),
            stop: Some(_),
            step: None
        }
    ));
    assert!(matches!(
        indices[3].kind,
        ExprKind::Slice {
            start: None,
            stop: None,
            step: Some(_)
        }
    ));
    let ExprKind::Index { index, .. } = expression("x[0,]").kind else {
        panic!()
    };
    assert!(matches!(index.kind,ExprKind::Tuple(items) if items.len()==1));
    for bad in ["x[]", "x[1,,2]", "x[1:2:3:4]", "x[:::]", "let x=:"] {
        assert!(parse("bad.u", bad).is_err(), "{bad}");
    }
}

#[test]
fn matrix_product_and_power_do_not_conflict_with_decorators_or_dereference() {
    let ExprKind::Unary {
        op: UnaryOp::Neg,
        expr,
    } = expression("-2 ** 3 ** 2").kind
    else {
        panic!()
    };
    let ExprKind::Binary {
        op: BinaryOp::Pow,
        right,
        ..
    } = expr.kind
    else {
        panic!()
    };
    assert!(matches!(
        right.kind,
        ExprKind::Binary {
            op: BinaryOp::Pow,
            ..
        }
    ));
    let ExprKind::Binary {
        op: BinaryOp::Add,
        left,
        ..
    } = expression("inputs @ weights + bias").kind
    else {
        panic!()
    };
    assert!(matches!(
        left.kind,
        ExprKind::Binary {
            op: BinaryOp::MatMul,
            ..
        }
    ));
    let ExprKind::Unary {
        op: UnaryOp::Deref,
        expr,
    } = expression("**p").kind
    else {
        panic!()
    };
    assert!(matches!(
        expr.kind,
        ExprKind::Unary {
            op: UnaryOp::Deref,
            ..
        }
    ));
    assert!(matches!(
        lex("test.u", "2**3").unwrap()[1].kind,
        TokenKind::Power
    ));
    let p = parse("case.u", "@factory() @direct fn compute() {}").unwrap();
    let Stmt::Def { decorators, .. } = &p.items[0] else {
        panic!()
    };
    assert!(decorators[0].factory);
    assert!(!decorators[1].factory);
}

#[test]
fn recovery_and_statement_walk_include_nested_imports() {
    let text = "let broken =\nlet a=1\nlet 12 = true\nlet b=2";
    let (p, errors) = parse_recovering("open.u", text);
    assert_eq!(errors.len(), 2);
    assert_eq!(p.items.len(), 2);
    let p = parse(
        "main.u",
        "let x = || { use outer; if true {mod child} }\na[(|| { use index; 0 })():]",
    )
    .unwrap();
    assert_eq!(
        statements(&p)
            .iter()
            .filter(|item| matches!(item, Stmt::Use { .. } | Stmt::Mod { .. }))
            .count(),
        3
    );
}

#[test]
fn every_truncated_interface_and_deeply_nested_input_terminates() {
    // Isolate this guard so a future regression reports a failed test rather
    // than hanging or aborting the rest of the test process.
    if std::env::var_os("U_TEST_PARSER_CHILD").is_some() {
        let source =
            "module api\nclass Box<Item> {\n let value: Item\n fn value2() -> (Item, int)\n}\n";
        for end in 0..=source.len() {
            let _ = parse_interface("truncated.ui", &source[..end]);
        }
        for source in [
            format!("{}1{}", "(".repeat(4000), ")".repeat(4000)),
            format!("{}true", "!".repeat(4000)),
            format!("let t: {}int{} = 0", "[".repeat(4000), "]".repeat(4000)),
            format!("1{}", "+1".repeat(4000)),
            format!("f{}", "()".repeat(4000)),
            format!("x{}", ".x".repeat(4000)),
            format!("{}let v=1", "pub ".repeat(4000)),
        ] {
            assert!(parse("deep.u", &source).is_err());
        }
        return;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "every_truncated_interface_and_deeply_nested_input_terminates",
        ])
        .env("U_TEST_PARSER_CHILD", "1")
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "parser subprocess: {status}");
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("parser did not make progress");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn lexical_recovery_keeps_error_offsets_and_never_lifts_locals_to_the_module() {
    let source = "let before=1\nfn f(){let x=9223372036854775808\nlet inner=2\nlet bad=\"oops\\q\"\ninner}\nlet after=3";
    let (program, errors) = parse_recovering("open.u", source);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].span.offset(), source.find("9223").unwrap());
    assert_eq!(errors[1].span.offset(), source.find("\\q").unwrap());
    assert_eq!(program.items.len(), 3);
    let Stmt::Def { body, .. } = &program.items[1] else {
        panic!()
    };
    assert!(
        matches!(&body.kind,ExprKind::Block(items) if items.len()==2 && matches!(&items[0],Stmt::Let{name,..} if name=="inner"))
    );
    assert!(parse("test.u", source).is_err());
    assert!(parse("test.u", "class X { let x=1 2 }").is_err());
}

#[test]
fn interface_call_conventions_preserve_labels_defaults_and_generic_annotations() {
    use u_syntax::{ParameterKind as Kind, ParameterSpec as Spec};
    let text = r#"module toolkit
fn transform<T>(
    value: T, /,
    offset: int = ...,
    *,
    scale: float = ...,
    label: str,
) -> T
class View {
    fn read(index: int, /, *, fallback: Option<int>=...) -> int
}
"#;
    let interface = parse_interface("toolkit.ui", text).unwrap();
    let InterfaceItem::Function {
        params,
        param_specs,
        span,
        ..
    } = &interface.items[0]
    else {
        panic!()
    };
    assert_eq!(params.len(), 4);
    assert_eq!(
        param_specs,
        &[
            Spec {
                kind: Kind::PositionalOnly,
                optional: false
            },
            Spec {
                kind: Kind::PositionalOrNamed,
                optional: true
            },
            Spec {
                kind: Kind::KeywordOnly,
                optional: true
            },
            Spec {
                kind: Kind::KeywordOnly,
                optional: false
            },
        ]
    );
    assert!(text[span.clone()].ends_with(") -> T"));
    let InterfaceItem::Class { methods, .. } = &interface.items[1] else {
        panic!()
    };
    assert_eq!(
        methods[0].params[1],
        ("fallback".to_string(), "Option<int>".to_string())
    );
    assert_eq!(
        methods[0].param_specs[1],
        Spec {
            kind: Kind::KeywordOnly,
            optional: true
        }
    );
    assert_eq!(&text[interface.annotations[6].span.clone()], "Option<int>");
}

#[test]
fn source_and_interface_signatures_share_markers_but_keep_distinct_defaults() {
    for invalid in [
        "/, x:int",
        "*,",
        "x:int, /, /",
        "x:int, *, y:int, /",
        "*, x:int, *, y:int",
        "x:int=..., y:int",
        "x:int=..., /, y:int",
        "x:int=1",
        "x:int=..",
        "x:int=. . .",
        "x:int=....",
        "x:int=... ...",
        "x:int,...",
        "*args",
        "**kwargs",
        "*args:any=...",
        "**kwargs:any=...",
        "*args:any, *other:str",
        "**args:any, **other:str",
        "*args:int, *, more:int",
        "*, *args:int",
        "*, **kwargs:int",
        "*, x:int, *args:int",
        "x:int, *args:int, /",
        "**kw:int, x:int",
        "**kw:int, *args:any",
        "**kw:int, /",
        "*x:int, **x:int",
        "x:int, *x:any",
        "*args:int, x:int, **x:str",
        "***params:str",
        "* *kwargs:any",
        "x:int, /, *, x:int",
    ] {
        let source = format!("module api\nfn test({invalid})->int");
        let error = parse_interface("api.ui", &source).unwrap_err();
        assert!(error.span.offset() >= source.find('(').unwrap(), "{source}");
        assert!(parse("api.u", &format!("interface I {{fn f({invalid})}}")).is_err());
        if invalid != "x:int=1" {
            assert!(
                parse("api.u", &format!("fn f({invalid}) {{}}")).is_err(),
                "{invalid}"
            );
        }
    }
    for valid in [
        "x:int, /",
        "*, x:int",
        "x:int=..., /, *, y:int",
        "x:int, /, y:int=..., *, z:int=...",
        "*args:any",
        "**kwargs:any",
        "*args:int, **kwargs:str",
        "x:bool, /, y:int=..., *args:[int], label:str, **kwargs:str,",
        "*, key:str, **options:float",
    ] {
        parse_interface("api.ui", &format!("module api\nfn test({valid})->int")).unwrap();
        parse("api.u", &format!("interface I {{fn f({valid})}}")).unwrap();
        assert!(parse("api.u", &format!("let f=|{valid}|1")).is_err());
        let declaration = format!("fn f({valid}) {{}}");
        let source = declaration.replace("=...", "=1");
        if valid.contains("=...") {
            assert!(parse("api.u", &declaration).is_err(), "{valid}");
        }
        let program = parse("api.u", &source).unwrap();
        let Stmt::Def { params, .. } = &program.items[0] else {
            panic!()
        };
        let interface =
            parse_interface("api.ui", &format!("module api\nfn test({valid})->int")).unwrap();
        let InterfaceItem::Function { param_specs, .. } = &interface.items[0] else {
            panic!()
        };
        assert_eq!(
            &params.iter().map(|p| p.spec()).collect::<Vec<_>>(),
            param_specs
        );
    }
}

#[test]
fn variadic_parameter_names_are_unprefixed_and_types_are_per_argument() {
    use u_syntax::ParameterKind as Kind;
    let source = r#"module arrays
class Group<T> {
    fn join(
        start: T, /, other: T = ...,
        *values: [T], separator: str,
        end: str = ..., **properties: (int, str),
    ) -> T
}
"#;
    let interface = parse_interface("arrays.ui", source).unwrap();
    let InterfaceItem::Class { methods, .. } = &interface.items[0] else {
        panic!()
    };
    let method = &methods[0];
    assert_eq!(method.params[2], ("values".into(), "[T]".into()));
    assert_eq!(method.params[5], ("properties".into(), "(int,str)".into()));
    assert_eq!(
        method
            .param_specs
            .iter()
            .map(|s| (s.kind, s.optional))
            .collect::<Vec<_>>(),
        [
            (Kind::PositionalOnly, false),
            (Kind::PositionalOrNamed, true),
            (Kind::VarPositional, false),
            (Kind::KeywordOnly, false),
            (Kind::KeywordOnly, true),
            (Kind::VarKeyword, false),
        ]
    );
    for (end, _) in source.char_indices() {
        let _ = parse_interface("truncated.ui", &source[..end]);
    }
}

#[test]
fn digit_separators_stay_between_adjacent_decimal_digits() {
    assert!(matches!(
        expression("-9_223_372_036_854_775_808").kind,
        ExprKind::Int(i64::MIN)
    ));
    assert!(matches!(
        expression("9_223_372_036_854_775_807").kind,
        ExprKind::Int(i64::MAX)
    ));
    assert!(matches!(
        expression("1_2.3_4e+0_1").kind,
        ExprKind::Float(123.4)
    ));
    assert!(matches!(expression("1_0e-0_2").kind, ExprKind::Float(0.1)));
    assert!(matches!(expression("_123").kind, ExprKind::Name(_)));
    assert!(matches!(
        expression("1._member").kind,
        ExprKind::Member { .. }
    ));
    for input in [
        "1_",
        "1__2",
        "1_.5",
        "1.2_",
        "1.2__5",
        "1e_1",
        "1e+_9",
        "2e1_",
        "1e9_99",
        "-9_223_372_036_854_775_809",
        "9_223_372_036_854_775_808",
    ] {
        assert!(parse("numbers.u", input).is_err(), "{input}");
    }
}

#[test]
fn comparison_chains_are_flat_and_preserve_operand_boundaries() {
    use u_syntax::ComparisonOp::{Binary, In, NotIn};
    let text = "a == b != c < d <= e > f >= g in h not in i";
    let chain = expression(text);
    assert_eq!(&text[chain.span], text);
    let ExprKind::ComparisonChain { first, rest } = chain.kind else {
        panic!()
    };
    assert_eq!(&text[first.span], "a");
    let expected = [
        Binary(BinaryOp::Eq),
        Binary(BinaryOp::Ne),
        Binary(BinaryOp::Lt),
        Binary(BinaryOp::Le),
        Binary(BinaryOp::Gt),
        Binary(BinaryOp::Ge),
        In,
        NotIn,
    ];
    assert_eq!(rest.len(), expected.len());
    for (((op, rhs), wanted), label) in rest
        .iter()
        .zip(expected)
        .zip(["b", "c", "d", "e", "f", "g", "h", "i"])
    {
        assert_eq!(*op, wanted);
        assert_eq!(&text[rhs.span.clone()], label);
    }
    let text = "enabled && -1 < i++ << 1 <= mask | 8";
    let ExprKind::Binary {
        op: BinaryOp::And,
        right,
        ..
    } = expression(text).kind
    else {
        panic!()
    };
    let ExprKind::ComparisonChain { first, rest } = right.kind else {
        panic!()
    };
    assert_eq!(&text[first.span], "-1");
    assert_eq!(&text[rest[0].1.span.clone()], "i++ << 1");
    assert_eq!(&text[rest[1].1.span.clone()], "mask | 8");
    let ExprKind::Binary {
        op: BinaryOp::Eq,
        left,
        right,
    } = expression("(a < b) == (c not in d)").kind
    else {
        panic!()
    };
    assert!(matches!(
        left.kind,
        ExprKind::Binary {
            op: BinaryOp::Lt,
            ..
        }
    ));
    assert!(matches!(
        right.kind,
        ExprKind::Membership { negated: true, .. }
    ));
    let ExprKind::Binary {
        op: BinaryOp::Eq,
        left,
        ..
    } = expression("(a < b < c) == true").kind
    else {
        panic!()
    };
    assert!(matches!(left.kind, ExprKind::ComparisonChain { .. }));
    let ExprKind::ComparisonChain { rest, .. } =
        expression("not in items ==\n other not in more").kind
    else {
        panic!()
    };
    assert_eq!(rest[0].0, In);
    assert_eq!(rest[2].0, NotIn);
    parse("not.u", "for not in xs {print(not)}").unwrap();
    let program = parse(
        "walk.u",
        "(if c {use one; 1} else:0) < (if c {use two; 2} else:0) < (if c {use three; 3} else:0)",
    )
    .unwrap();
    let uses = statements(&program)
        .into_iter()
        .filter_map(|s| {
            if let Stmt::Use { span, .. } = s {
                Some(span.start)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(uses.len(), 3);
    assert!(uses.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn flat_comparison_chains_share_the_parser_complexity_limit() {
    let ordinary = "0 < ".repeat(24) + "1";
    let ExprKind::ComparisonChain { rest, .. } = expression(&ordinary).kind else {
        panic!()
    };
    assert_eq!(rest.len(), 24);
    // A flat vector must still charge one level per link, just like a
    // left-associated expression. Fail during parsing, before walking it.
    let huge = "0 < ".repeat(5_000) + "1";
    let error = parse("limit.u", &huge).unwrap_err();
    assert!(error.message.contains("syntax nesting limit"));
    assert!(error.span.offset() < 48 * 4);
    assert!(!parse_recovering("limit.u", &huge).1.is_empty());
    for text in [
        "a < b <",
        "a == b not in",
        "a < b < < c",
        "a < b <<= 1",
        "a in b = c",
    ] {
        assert!(parse("bad.u", text).is_err(), "{text}");
    }
}

#[test]
fn membership_uses_both_operands_and_contextual_not() {
    let text = "4 + 1 not in\n [5,6] && not in [7]";
    let expr = expression(text);
    let ExprKind::Binary {
        left,
        op: BinaryOp::And,
        right,
    } = expr.kind
    else {
        panic!()
    };
    let ExprKind::Membership {
        needle,
        container,
        negated: true,
    } = left.kind
    else {
        panic!()
    };
    assert_eq!(&text[needle.span], "4 + 1");
    assert_eq!(&text[container.span], "[5,6]");
    assert!(matches!(
        right.kind,
        ExprKind::Membership { negated: false, .. }
    ));
    for src in ["x not y", "x in", "x not in", "x in y = z"] {
        assert!(parse("membership.u", src).is_err(), "{src}");
    }
}

#[test]
fn shifting_needs_adjacent_angles_only_in_expression_context() {
    for text in [
        "a < < b", "a > > b", "a > >= b", "a < <= b", "a / / b", "a / /= b",
    ] {
        assert!(parse("bits.u", text).is_err(), "{text}");
    }
    for text in [
        "xs[i()] <<= 6",
        "ys.x >>= 2",
        "a ^= b",
        "a |= b",
        "a &= b",
        "a //= b",
    ] {
        let expr = expression(text);
        assert!(matches!(expr.kind, ExprKind::CompoundAssign { .. }));
        assert_eq!(&text[expr.span], text);
    }
    let text = "let value:Array<Option<Array<int>>>=[Some([4])]\nlet mask=|x:int| x>>2|1";
    parse("bits.u", text).unwrap();
    let expr = expression("x < (a << b + 1) & y ^ t | m");
    let ExprKind::Binary {
        op: BinaryOp::Lt,
        right,
        ..
    } = expr.kind
    else {
        panic!()
    };
    let ExprKind::Binary {
        op: BinaryOp::BitOr,
        left,
        ..
    } = right.kind
    else {
        panic!()
    };
    let ExprKind::Binary {
        op: BinaryOp::BitXor,
        left,
        ..
    } = left.kind
    else {
        panic!()
    };
    let ExprKind::Binary {
        op: BinaryOp::BitAnd,
        left,
        ..
    } = left.kind
    else {
        panic!()
    };
    assert!(matches!(
        left.kind,
        ExprKind::Binary {
            op: BinaryOp::Shl,
            ..
        }
    ));
}

#[test]
fn lambda_annotations_are_independent_and_keep_explicit_any() {
    let source = "|\n first, second:int, third:any, last,\n|{first+second}";
    let program = parse("lambda.u", source).unwrap();
    let (recovered, errors) = parse_recovering("lambda.u", source);
    assert!(errors.is_empty());
    assert_eq!(recovered, program);
    let Stmt::Expr(Expr {
        kind: ExprKind::Lambda { params, body },
        ..
    }) = &program.items[0]
    else {
        panic!("expected lambda");
    };
    assert!(matches!(body.kind, ExprKind::Block(_)));
    assert_eq!(params.len(), 4);
    for (param, (name, written, fallback)) in params.iter().zip([
        ("first", "", "any"),
        ("second", "int", "int"),
        ("third", "any", "any"),
        ("last", "", "any"),
    ]) {
        assert_eq!(&source[param.span.clone()], name);
        assert_eq!(param.annotation, written);
        assert_eq!(param.annotation_or_any(), fallback);
        assert!(param.default.is_none());
        assert_eq!(param.kind, u_syntax::ParameterKind::PositionalOrNamed);
    }
    assert_eq!(program.annotations.len(), 2);
    assert_eq!(&source[program.annotations[0].span.clone()], "int");
    assert_eq!(&source[program.annotations[1].span.clone()], "any");
}

#[test]
fn lambda_delimiters_and_infix_pipes_are_distinct_without_spaces() {
    for (source, expected, count) in [
        ("|x|x*2", BinaryOp::Mul, 1),
        ("|x,y:int|x|y", BinaryOp::BitOr, 2),
        ("|a,b|a||b", BinaryOp::Or, 2),
        ("||true||false", BinaryOp::Or, 0),
    ] {
        let ExprKind::Lambda { params, body } = expression(source).kind else {
            panic!("expected lambda in {source}");
        };
        assert_eq!(params.len(), count);
        assert!(matches!(body.kind, ExprKind::Binary { op, .. } if op == expected));
    }
    for (source, expected) in [("x|y", BinaryOp::BitOr), ("x||y", BinaryOp::Or)] {
        assert!(matches!(expression(source).kind, ExprKind::Binary { op, .. } if op == expected));
    }
    for source in [
        "|x| x*2",
        "|a,b|{a+b}",
        "map(|x|x+1)",
        "|x| |y| x|y",
        "||42",
    ] {
        parse("lambda.u", source).unwrap();
    }
}

#[test]
fn only_lambda_parameters_can_omit_types_and_their_arity_stays_fixed() {
    for source in [
        "fn f(x) {}",
        "fn f(x=1) {}",
        "class C { fn f(x) {} }",
        "impl fn(x) for C {}",
        "interface I { fn f(x) }",
        "@lang(\"print\")\nfn print(value)",
        "extern c \"lib\" { fn f(x)->int }",
    ] {
        let error = parse("declaration.u", source).unwrap_err();
        assert!(
            error.message.contains("a type after parameter name"),
            "{source}: {error}"
        );
    }
    assert!(parse_interface("declaration.ui", "module M\nfn f(x)").is_err());
    for source in [
        "|x, x:int|x",
        "|x:|x",
        "|x=1|x",
        "|x:int=1|x",
        "|x, /|x",
        "|*, x|x",
        "|*args:any|args",
        "|**kwargs:any|kwargs",
        "|x||y",
        "|x|",
    ] {
        assert!(parse("lambda.u", source).is_err(), "{source}");
    }
}
