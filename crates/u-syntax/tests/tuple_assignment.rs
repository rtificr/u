//! Tuple packing belongs to statement values. Delimited expressions keep
//! their own commas, assignment precedence and source coordinates.
use u_syntax::{
    BindingPattern as B, Expr, ExprKind as E, Stmt, parse, parse_recovering, statements,
};

fn tuple(expr: &Expr) -> &[Expr] {
    let E::Tuple(values) = &expr.kind else {
        panic!("{expr:?}")
    };
    values
}

#[test]
fn unpack_assignments_reuse_patterns_and_preserve_byte_spans() {
    let text = r#"# 🍏
(left, (right, ...inner, _)), ...outer, _ = ("🟣", (1, 2, 3)), 4, (5)
(first,) = (only,)
(...all,) = data
...prefix, last = source
"#;
    let program = parse("tuples.u", text).unwrap();
    let [
        Stmt::UnpackAssign {
            pattern: B::Tuple(items, range),
            value,
            span,
        },
        first,
        all,
        prefix,
    ] = program.items.as_slice()
    else {
        panic!("{:?}", program.items)
    };
    assert_eq!(
        &text[range.clone()],
        "(left, (right, ...inner, _)), ...outer, _"
    );
    assert_eq!(&text[span.clone()], text.lines().nth(1).unwrap());
    assert_eq!(&text[value.span.clone()], r#"("🟣", (1, 2, 3)), 4, (5)"#);
    assert_eq!(tuple(value).len(), 3);
    let B::Tuple(pair, _) = &items[0] else {
        panic!()
    };
    let B::Tuple(parts, _) = &pair[1] else {
        panic!()
    };
    for (part, expected) in [(&items[1], "outer"), (&parts[1], "inner")] {
        let B::Rest {
            name,
            name_span,
            span,
        } = part
        else {
            panic!()
        };
        assert_eq!(name, expected);
        assert_eq!(&text[name_span.clone()], expected);
        assert_eq!(&text[span.clone()], format!("...{expected}"));
    }
    for (stmt, pattern) in [
        (first, "(first,)"),
        (all, "(...all,)"),
        (prefix, "...prefix, last"),
    ] {
        let Stmt::UnpackAssign {
            pattern: target, ..
        } = stmt
        else {
            panic!()
        };
        assert_eq!(&text[target.span().clone()], pattern);
    }
}

#[test]
fn statement_values_pack_after_normal_expression_precedence() {
    let text = r#"let pair: (int, int) = x + 1, y * 2
const left, right = (a), (b)
pair = f(a, b), grid[1, 2]
left, right = right, left
return -x, y == z, (v,)
"#;
    let program = parse("pack.u", text).unwrap();
    let [
        Stmt::Let { value, .. },
        Stmt::Unpack {
            constant: true,
            value: init,
            ..
        },
        Stmt::Expr(assign),
        Stmt::UnpackAssign { value: swap, .. },
        Stmt::Return {
            value: Some(ret), ..
        },
    ] = program.items.as_slice()
    else {
        panic!()
    };
    assert!(
        matches!(tuple(value), [a, b] if matches!(a.kind, E::Binary{..}) && matches!(b.kind,E::Binary{..}))
    );
    assert_eq!(&text[init.span.clone()], "(a), (b)");
    let E::Assign { target, value } = &assign.kind else {
        panic!()
    };
    assert!(matches!(&target.kind,E::Name(name) if name=="pair"));
    assert_eq!(&text[assign.span.clone()], "pair = f(a, b), grid[1, 2]");
    assert_eq!(&text[value.span.clone()], "f(a, b), grid[1, 2]");
    let [call, subscript] = tuple(value) else {
        panic!()
    };
    assert!(matches!(&call.kind,E::Call {args,..} if args.len()==2));
    assert!(matches!(&subscript.kind,E::Index {index,..} if tuple(index).len()==2));
    assert_eq!(&text[swap.span.clone()], "right, left");
    assert_eq!(tuple(ret).len(), 3);
    assert_eq!(tuple(&tuple(ret)[2]).len(), 1);
}

#[test]
fn ordinary_assignments_and_delimited_commas_keep_their_meanings() {
    let text = r#"(name) = value
(a, b)
f(a = x, b)
let xs = [a = value, b]
let obj = {1: a = x, 2: y}
let p = (x = a, y = b)
let q = (x, y)
let r = (x for x, y in rows)
let nested = (a, b).member(c, d)
(name) = a, b
"#;
    let program = parse("ordinary.u", text).unwrap();
    let [
        Stmt::Expr(a),
        Stmt::Expr(t),
        Stmt::Expr(f),
        Stmt::Let { value: xs, .. },
        Stmt::Let { value: dict, .. },
        Stmt::Let { value: p, .. },
        Stmt::Let { value: q, .. },
        Stmt::Let { value: r, .. },
        Stmt::Let { value: nested, .. },
        Stmt::Expr(last),
    ] = program.items.as_slice()
    else {
        panic!()
    };
    assert!(matches!(&a.kind,E::Assign{value,..} if matches!(value.kind,E::Name(_))));
    assert_eq!(tuple(t).len(), 2);
    assert!(
        matches!(&f.kind,E::Call{args,..} if args.len()==2 && matches!(args[0].value.kind,E::Assign{..}))
    );
    assert!(
        matches!(&xs.kind,E::Array(items) if items.len()==2 && matches!(items[0].kind,E::Assign{..}))
    );
    assert!(
        matches!(&dict.kind,E::Dict(items) if items.len()==2 && matches!(items[0].1.kind,E::Assign{..}))
    );
    assert!(
        tuple(p)
            .iter()
            .all(|item| matches!(item.kind, E::Assign { .. }))
    );
    assert_eq!(tuple(q).len(), 2);
    assert!(matches!(r.kind, E::Comprehension { .. }));
    assert!(matches!(nested.kind, E::Call { .. }));
    assert!(matches!(&last.kind,E::Assign{value,..} if tuple(value).len()==2));
}

#[test]
fn assignment_commas_and_leading_rest_cross_only_intended_lines() {
    let text = "let a, b =\n 1, # continue\n 2\n...front, end = row\n .values()\n(a,\n b,\n) =\n b,\n a\nlet pair =\n (a,b)\npair = a,\n b\nreturn\n(a,b)";
    let program = parse("lines.u", text).unwrap();
    let [
        Stmt::Unpack { .. },
        Stmt::UnpackAssign { value, .. },
        Stmt::UnpackAssign { .. },
        Stmt::Let { .. },
        Stmt::Expr(_),
        Stmt::Return { value: None, .. },
        Stmt::Expr(t),
    ] = program.items.as_slice()
    else {
        panic!()
    };
    assert_eq!(&text[value.span.clone()], "row\n .values()");
    assert_eq!(tuple(t).len(), 2);
}

#[test]
fn invalid_swaps_and_ambiguous_assignment_chains_never_become_expressions() {
    for source in [
        "a, = pair",
        "x, y",
        "a, a = pair",
        "a, (b, a) = pair",
        "(a, ...a) = pair",
        "...x = pair",
        "a, ...b, ...c = pair",
        "a, . . .b = pair",
        "(a, ()) = pair",
        "(), a = pair",
        "a, table[0] = pair",
        "f(), x = pair",
        "(a.b, c) = pair",
        "a, *ptr = pair",
        "(1, x) = pair",
        "a, b += pair",
        "(a,b) **= pair",
        "a, b = x,",
        "a, b = x, y,",
        "a = v,",
        "a += x, y",
        "(a = x), y",
        "a, b = c, d = x",
        "a = b = c, d",
        "a = b += 1, c",
        "return x,",
        "return a = x, y",
        "let pair = x,",
        "const a, b = x,",
        "a, b = ;",
        "let pair = (a,b) = other",
        "call((a,b)=other)",
        "if test: a, b = values",
        "pub a, b = values",
        "@mark\na, b = pair",
        "x, y = a; ,b",
    ] {
        assert!(parse("invalid.u", source).is_err(), "{source}");
        assert!(
            !parse_recovering("invalid.u", source).1.is_empty(),
            "{source}"
        );
    }
}

#[test]
fn failed_swaps_report_the_bad_name_and_recover_at_statement_boundaries() {
    let text = "# 🌊\nleft, (right, ...left) = pair\nlet safe = 42\na, b += c; (a, b) = good\nlet done = 3";
    let (program, errors) = parse_recovering("bad.u", text);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].span.offset(), text.rfind("left").unwrap());
    assert_eq!(errors[0].span.len(), 4);
    assert_eq!(errors[1].span.offset(), text.find("+=").unwrap());
    assert!(matches!(
        program.items.as_slice(),
        [
            Stmt::Let { .. },
            Stmt::UnpackAssign { .. },
            Stmt::Let { .. }
        ]
    ));
}

#[test]
fn traversal_discovers_nested_imports_once_in_source_order() {
    let text = r#"a, b = if cond { use left; value } else: 0, (|| { use right; 1 })()"#;
    let program = parse("imports.u", text).unwrap();
    let uses = statements(&program)
        .into_iter()
        .filter_map(|item| match item {
            Stmt::Use { span, .. } => Some(&text[span.clone()]),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(uses, ["use left", "use right"]);
}

#[test]
fn wide_tuples_are_iterative_and_deep_assignments_respect_the_budget() {
    let wide = format!("{}last = {}0", "_,".repeat(5000), "1,".repeat(5000));
    let program = parse("wide.u", &wide).unwrap();
    let Stmt::UnpackAssign {
        pattern: B::Tuple(items, _),
        value,
        ..
    } = &program.items[0]
    else {
        panic!()
    };
    assert_eq!(items.len(), 5001);
    assert_eq!(tuple(value).len(), 5001);
    for source in [
        format!("{}a{} = pair", "(".repeat(4000), ",)".repeat(4000)),
        format!("left,right = x, {}a{}", "(".repeat(4000), ")".repeat(4000)),
        format!("left,right = {},y", "x+".repeat(4000) + "x"),
    ] {
        let error = parse("deep.u", &source).unwrap_err();
        assert!(error.message.contains("nesting"), "{error}");
    }
}
