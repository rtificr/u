use u_syntax::{ExprKind, Stmt, parse, parse_recovering, statements};

#[test]
fn all_exception_paths_are_preflighted_and_keep_their_source_positions() {
    let code = r#"
try { use a; raise "error" }
except (if true { use b; k } else: alternate) as caught {
    use c
    raise
} except { use d } finally { use e }
[3]
"#;
    let ast = parse("exception.u", code).unwrap();
    assert_eq!(ast.items.len(), 2);
    assert_eq!(
        statements(&ast)
            .iter()
            .filter(|s| matches!(s, Stmt::Use { .. }))
            .count(),
        5
    );
    let Stmt::Expr(expr) = &ast.items[0] else {
        panic!()
    };
    let ExprKind::Try {
        handlers,
        finally: Some(_),
        ..
    } = &expr.kind
    else {
        panic!()
    };
    let (_, span) = handlers[0].binding.as_ref().unwrap();
    assert_eq!(&code[span.clone()], "caught");
    assert_eq!(&code[handlers[1].span.clone()], "except { use d }");
    assert!(code[expr.span.clone()].ends_with("finally { use e }"));
}

#[test]
fn malformed_exception_regions_and_catch_all_order_are_rejected() {
    for code in [
        "try {}",
        "try {} except",
        "try {} except as {}",
        "try {} except {} except X {}",
        "try {} finally {} finally {}",
        "try {} finally {} except {}",
        "try {}; except {}",
        "try {} except bad as 0 {}",
        "try {} except as e:",
    ] {
        assert!(parse("bad.u", code).is_err(), "{code}");
        assert!(!parse_recovering("bad.u", code).1.is_empty(), "{code}");
    }
    parse("names.u", "obj.try(raise: false, finally: true).except()").unwrap();
}
