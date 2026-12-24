//! Exception expressions share ordinary control-flow joins and lexical scopes.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn analyze(text: &str) -> Analysis {
    let host = u_syntax::parse_interface(
        "host.ui",
        r#"module host
class Error {}
class Other {}
fn fail() -> int
"#,
    )
    .unwrap();
    let p = u_syntax::parse("exceptions.u", text)
        .unwrap_or_else(|e| panic!("parse error at {}: {e}\n{text}", e.span.offset()));
    u_types::analyze(&p, "exceptions.u", text, &[host], &HashMap::new())
}
fn ok(text: &str) -> Analysis {
    let checked = analyze(text);
    assert!(checked.errors.is_empty(), "{:?}\n{text}", checked.errors);
    checked
}
fn result(text: &str) -> Type {
    ok(text).expr_types.pop().unwrap().1
}
fn bad(text: &str, reason: &str) {
    let checked = analyze(text);
    assert!(
        checked.errors.iter().any(|e| e.message.contains(reason)),
        "expected {reason:?}, got {:?}\n{text}",
        checked.errors
    );
}

#[test]
fn try_joins_handler_values_and_discards_cleanup_tails() {
    assert_eq!(result(r#"try: 3 finally: "ignored""#), Type::Int);
    assert_eq!(result(r#"try { raise "fail" } except: 42"#), Type::Int);
    assert_eq!(
        result(r#"try: 3 except: "fallback""#),
        Type::Union(vec![Type::Int, Type::Str])
    );
    assert_eq!(result(r#"try: 3 finally: raise "fail""#), Type::Never);
    assert_eq!(
        result("use host; try: host.fail() except host.Error: raise except: 1"),
        Type::Int
    );
    ok(r#"fn read()->int { try { "discarded" } finally { return 2 } }"#);
    ok(r#"fn stop()->int: raise "always fails""#);
    bad(r#"let n:int=try: 3 except: "bad""#, "expected type int");
    bad("try { missing } except: 1", "missing");
    bad("try: 1 finally { badCleanup }", "badCleanup");
    bad(
        "fn f(x:int, /) {}; let g=try:f except:f; g(x:1)",
        "positional-only",
    );
}

#[test]
fn only_flat_tuples_of_known_foreign_classes_are_selectors() {
    ok(r#"use host
        let errors=(host.Error,host.Other)
        try { raise host.Error } except errors as reason { raise reason } except: 0
        try: raise host.Other() except host.Other: 1"#);
    ok("use dynamic; try: dynamic.f() except dynamic.Error as e: e.detail");
    ok("let kind:any=(); try: 0 except kind: 1");
    for selector in [
        "1",
        r#""error""#,
        "false",
        "()",
        "host.Error()",
        "Local",
        "(host.Error, 2)",
        "(host.Error, (host.Other,))",
        "[host.Error]",
    ] {
        bad(
            &format!("use host; class Local {{}}; try: 1 except {selector}: 2"),
            "foreign exception class",
        );
    }
    for value in [
        "1",
        "true",
        "[]",
        "()",
        "Local",
        "Local()",
        r#"if true: "x" else: 1"#,
    ] {
        bad(
            &format!("class Local {{}}; raise {value}"),
            "raise requires",
        );
    }
    bad("raise missing", "missing");
    bad("try: 1 except missing: 2", "missing");
}

#[test]
fn handler_bindings_are_dynamic_mutable_and_lexically_scoped() {
    let text = r#"let reason=1
try { raise "bad" } except as reason { reason.detail(); reason=true }
let n:int=reason"#;
    let analysis = ok(text);
    let start = text.find("as reason").unwrap() + 3;
    assert!(analysis.expr_types.contains(&(start..start + 6, Type::Any)));
    bad("try: 1 except as err: 2; err", "unknown variable");
    bad("try: 1 except as err: 2 finally: err", "unknown variable");
    bad(
        "use host; try: 1 except host.Error as err: err except: err",
        "unknown variable",
    );
    bad("try { let tmp=2; tmp } except: tmp", "unknown variable");
}

#[test]
fn bare_raise_is_lexical_and_does_not_escape_to_deferred_code() {
    ok(r#"try { raise "fail" } except as e {
        if true { try: 1 finally { raise } }
        [if true { raise } else: x for x in [1]]
        {x:if true { raise } else: x for x in [1]}
        try { raise } except { raise }
    }"#);
    for text in [
        "raise",
        "try { raise } except: 1",
        "try: 1 except: 2 finally { raise }",
        "try: 1 except { fn later() { raise } }",
        "try: 1 except { fn later(n:int=raise) {} }",
        "try: 1 except { let later=|| raise }",
        "try: 1 except { class Box { let value=raise } }",
        "try: 1 except { let later=((raise) for x in [1]) }",
        "try: 1 except { raise }; raise",
    ] {
        bad(text, "outside an except handler");
    }
    ok("try: 1 except { fn nested() { try: 1 except { raise } } }");
}

#[test]
fn cleanup_control_supersedes_pending_lambda_returns_and_keeps_outer_exits() {
    let override_return = r#"let f=|| { try { return "ignored" } except { return false } finally { return 7 } }; f()"#;
    assert_eq!(result(override_return), Type::Int);
    let preserve_prior = r#"let f=|b:bool| {
        if b { return 0 }
        try { return "discarded" } finally { raise "failed" }
    }; f(true)"#;
    assert_eq!(result(preserve_prior), Type::Int);
    let conditional = r#"let f=|b:bool| {
        try { return 1 } finally { if b { return "alternate" } }
    }; f(true)"#;
    assert_eq!(result(conditional), Type::Union(vec![Type::Int, Type::Str]));
    ok("for i in range(3) { try { if i==0: continue } finally { if i>1: break } }");
    bad("try: 1 finally: break", "outside a loop");
}

#[test]
fn managed_errors_can_be_suppressed_after_entry() {
    for body in [
        r#"with m {raise "error"}"#,
        "with m {return host.fail()}",
        "with m {host.fail(); return 1}",
        "with m {return 1 / 0}",
        "with m as (x,y) {return 7}",
        "with (m, m) {return 7}",
        "with m {let x:int=m; return x}",
        "with m {let b=m; if b {return 1} else {return 2}}",
        "with m {if b {host.fail()}; return 1}",
        "with m {try {return 7} finally {host.fail()}}",
        r#"with m {return if b: 7 else: raise "no"}"#,
    ] {
        let prefix = "use host; fn f(m:any,b:bool)->int";
        bad(&format!("{prefix} {{ {body} }}"), "expected type int");
        bad(
            &format!(r#"{prefix} {{ {body}; "wrong" }}"#),
            "expected type int",
        );
        ok(&format!("{prefix} {{ {body}; 0 }}"));
    }
    assert_eq!(
        result(r#"use dynamic; with dynamic.scope() {raise "error"}"#),
        Type::Unit
    );
    assert_eq!(
        result(r#"use dynamic; let f=||{with dynamic.scope() {raise "error"}; "after"}; f()"#),
        Type::Str
    );
    assert_eq!(
        result(
            r#"use dynamic; let f=||{try {return 7} finally {with dynamic.scope() {raise "error"}}}; f()"#
        ),
        Type::Int
    );
}

#[test]
fn managers_do_not_suppress_control_transfers_or_their_own_entry_errors() {
    for body in [
        "with m {return 7}",
        "with m {return -1}",
        "with m {return n}",
        "with m as x {return x}",
        "with m {let x=n; return x}",
        "with m {if flag {return n} else {return 0}}",
        "with m {if flag {return n}; return 0}",
        "with m {return if flag: n else: 0}",
        "with m {try {return n} finally {}}",
        "with m {try {return n} except {return 0}}",
        r#"with m {false && (raise "ignored"); return n}"#,
        r#"with m {try {raise "error"} finally {return 7}}"#,
        r#"with (raise "entry") {}"#,
    ] {
        ok(&format!("fn f(m:any,n:int,flag:bool)->int {{ {body} }}"));
    }
    for jump in ["break", "continue"] {
        ok(&format!(
            r#"let f=|m:any|{{
                for i in range(1) {{
                    try {{return "discarded"}} finally {{with m {{ {jump} }}}}
                }}
                7
            }}
            let g:fn(any)->int=f"#
        ));
    }
}

#[test]
fn short_circuiting_can_return_a_native_bool_even_when_the_rhs_exits() {
    for expr in [
        "false &&",
        "true ||",
        "let x:any=false; x &&",
        "let x=if true:false else:1; x &&",
        "let x=if true:2 else:true; x ||",
    ] {
        assert_eq!(result(&format!(r#"{expr} (raise "rhs")"#)), Type::Bool);
    }
    for expr in ["true &&", "false ||", "1 &&", r#"(raise "lhs") ||"#] {
        assert_eq!(result(&format!(r#"{expr} (raise "rhs")"#)), Type::Never);
    }
    bad(
        r#"fn f<T>(x:T)->int{x && (raise "rhs")}"#,
        "expected type int",
    );
    bad(
        r#"use host; fn f(x:host.Error)->int{x || (raise "rhs")}"#,
        "expected type int",
    );
    bad("false && 1", "expected type bool");
    bad("true || missing", "unknown variable");
}

#[test]
fn unreachable_branches_do_not_widen_lambda_returns_and_still_get_checked() {
    for body in [
        r#"if (raise "test") {return "ignored"} else {return false}"#,
        r#"while (raise "test") {return "ignored"}"#,
        r#"while false {return "ignored"}; 7"#,
        r#"for i in (raise "source") {return "ignored"}"#,
        r#"with (raise "entry") {return "ignored"}"#,
        r#"try {return 7} except (raise "selector") {return "ignored"} except {return false}"#,
        r#"try {return 7} finally {false && (if true {return "ignored"} else:false)}"#,
        r#"true || (if true {return "ignored"} else:false); 7"#,
        r#"(raise "left") + (if true {return "ignored"} else:0)"#,
        r#"(raise "left") in (if true {return "ignored"} else:[2])"#,
        r#"0 < (raise "middle") < (if true {return "ignored"} else:2)"#,
    ] {
        ok(&format!("let f=|| {{ {body} }}; let g:fn()->int=f"));
    }
    assert_eq!(
        result(r#"try: 7 except (raise "selector"): false except: "later""#),
        Type::Int
    );
    bad(
        r#"try: 7 except (raise "selector"): missing"#,
        "unknown variable",
    );
    bad(r#"with (raise "entry") {missing}"#, "unknown variable");
    bad(
        r#"fn f()->int{false && (if true {return "bad"} else:true); 7}"#,
        "expected type int",
    );
}
