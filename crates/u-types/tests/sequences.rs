//! Native sequence operators, assignment contracts and bounded tuple shapes.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn check(source: &str) -> Analysis {
    let program = u_syntax::parse("seq.u", source)
        .unwrap_or_else(|e| panic!("{e} at {} in {source}", e.span.offset()));
    u_types::analyze(&program, "seq.u", source, &[], &HashMap::new())
}

fn ok(source: &str) -> Analysis {
    let analysis = check(source);
    assert!(
        analysis.errors.is_empty(),
        "{:?}\n{source}",
        analysis.errors
    );
    analysis
}

fn result(source: &str) -> Type {
    ok(source).expr_types.pop().unwrap().1
}

fn bad(source: &str, reason: &str) {
    let analysis = check(source);
    assert!(
        analysis.errors.iter().any(|e| e.message.contains(reason)),
        "expected {reason:?}, got {:?}\n{source}",
        analysis.errors
    );
}

#[test]
fn sequence_repetition_respects_element_types_and_operand_order() {
    for count in ["-2", "0", "1", "7", "n", "(n+2)"] {
        for (sequence, ty) in [
            (r#""β""#, Type::Str),
            ("[1, 3]", Type::Array(Box::new(Type::Int))),
            ("[]", Type::Array(Box::new(Type::Any))),
            (
                "[[true]]",
                Type::Array(Box::new(Type::Array(Box::new(Type::Bool)))),
            ),
        ] {
            for expr in [
                format!("{sequence} * {count}"),
                format!("{count} * {sequence}"),
            ] {
                assert_eq!(result(&format!("let n=3; {expr}")), ty, "{expr}");
            }
        }
    }
    for bad_count in ["true", "1.0", r#""3""#, "()", "[1]", "(1,)", "&n"] {
        for source in [format!("[1] * {bad_count}"), format!("{bad_count} * [1]")] {
            bad(&format!("let n=2; {source}"), "int count");
        }
    }
    for source in [
        "() * 3",
        "3 * ()",
        "(1,) + ()",
        "() + (1,)",
        "let xs=[1]; (&xs)*2",
    ] {
        assert!(!check(source).errors.is_empty(), "{source}");
    }
}

#[test]
fn tuple_lengths_follow_repeat_and_concat_for_index_spread_and_patterns() {
    let expected = Type::Tuple(vec![Type::Int, Type::Str, Type::Int, Type::Str, Type::Bool]);
    for prefix in [r#"(1,"a")*2"#, r#"2*(1,"a")"#, r#"(1,"a")+(2,"b")"#] {
        let expr = format!("({prefix})+(false,)");
        assert_eq!(result(&expr), expected, "{expr}");
        assert_eq!(result(&format!("({expr})[-2]")), Type::Str);
        assert_eq!(result(&format!("let a,b,...mid,z={expr}; z")), Type::Bool);
        ok(&format!(
            "fn take(a:int,b:str,c:int,d:str,e:bool) {{}}; take(...({expr}))"
        ));
        bad(&format!("({expr})[5]"), "tuple index out of range");
        bad(&format!("let a,b={expr}"), "unpacking expects");
        bad(&format!("let t:(int,str)={expr}"), "expected type");
    }
    assert_eq!(
        result("(((3,) * 3) + (true,)) * 2"),
        Type::Tuple(
            [Type::Int, Type::Int, Type::Int, Type::Bool]
                .into_iter()
                .cycle()
                .take(8)
                .collect()
        )
    );
}

#[test]
fn tuple_repetition_cannot_invent_unit_or_expand_past_the_type_budget() {
    for expr in [
        "(1,2)*0",
        "-3*(1,2)",
        "(1,) * -9223372036854775808",
        "let n=2; (1,)*n",
        "let n=3; (n*(true,))[0]",
        "(1,)*8192",
        "(1,2,3)*9223372036854775807",
        "([1],)*4096",
        "let long=(1,)*4096; long+long",
        "(((1,)*64)*64)*64",
    ] {
        assert_eq!(result(expr), Type::Any, "{expr}");
    }
    assert!(matches!(result("(1,)*8191"), Type::Tuple(fields) if fields.len()==8191));
    ok("len((1,) * 0); len((1,)* -1)");
    // Immediate patterns may retain more slots than their joined array
    // types expose. Bound that additional information independently.
    assert_eq!(
        result("let (...items,)=[1]*9223372036854775807; items").to_string(),
        "[int]"
    );
    assert_eq!(
        result("let (...rows,)=[[1]*8191]*8191; rows").to_string(),
        "[[int]]"
    );
}

#[test]
fn compound_stores_are_checked_against_the_original_type() {
    ok(r#"let s="β"; s*=2; let rows=[[1]]; rows[0]*=3; let x=(true,); x*=1"#);
    ok("fn resize(n:int) { let pair=(1,2); pair*=n }");
    for suffix in ["*=0", "*=-1", "*=2", "*=9223372036854775807", "+=(3,)"] {
        bad(
            &format!("let pair=(1,2); pair{suffix}"),
            "length of a fixed tuple",
        );
    }
    bad("let n=1; n*=[1]", "expected type int");
    bad("let n=1; n*=(1,)", "expected type int");
    bad("let x=[1]; x*=false", "int count");
    bad("const x=[1]; x*=2", "constant");
    bad("let xs=[1]; xs*=2; xs.push(false)", "expected type int");
}

#[test]
fn no_changes_to_numeric_overloads_user_interfaces_or_dynamic_paths() {
    for (source, ty) in [
        ("2*3", Type::Int),
        ("1.5*2", Type::Float),
        ("2*1.5", Type::Float),
        ("let n=2; n.mul(4)", Type::Int),
        ("let n:any=2; [1]*n", Type::Any),
        ("let x:any=2; x*(1,)", Type::Any),
        ("use host; host.tensor * [2]", Type::Any),
        ("use host; (1,2) + host.tensor", Type::Any),
        (r#"(raise "stop") * (1,)"#, Type::Never),
        (r#"[1] * (raise "stop")"#, Type::Never),
        (r#"(1,2)*2 == (1,2,1,2)"#, Type::Bool),
        (
            "class M {}; impl Mul for M {fn mul(other:[int])->int:1}; M()*[2]",
            Type::Int,
        ),
        (
            "class M {}; impl Add for M {fn add(other:(int,))->bool:true}; M()+(2,)",
            Type::Bool,
        ),
    ] {
        assert_eq!(result(source), ty, "{source}");
    }
    bad("let n=2; n.mul([1])", "expected type int");
    bad("let n=2; n.mul((3,))", "expected type int");
    bad("let n=if true:1 else:false; [2]*n", "int count");
    assert_eq!(
        result(r#"(if true: [1] else: "a") * 2"#),
        Type::Union(vec![Type::Array(Box::new(Type::Int)), Type::Str])
    );
}

#[test]
fn generic_results_and_contextual_callbacks_flow_through_sequence_operators() {
    ok(r#"
        fn copies<T>(xs:[T], n:int)->[T]: n*xs
        fn twice<T>(item:T)->(T,T): (item,)*2
        fn join<L,R>(a:L,b:R)->(L,R):(a,)+(b,)
        let useBoth:(int,str)=join(copies([3],2)[0],twice("a")[1])
        fn inc(x:int, extra:int=1)->int:x+extra
        let callbacks:[fn(int)->int]=2*[inc]
        fn* source()->Iterator<fn(int)->int>{ yield from [inc]*2 }
        callbacks[0](2)
    "#);
    let source = r#"
        let callbacks:[fn(int)->int]=[|item|item+1]*3
        let pair:(fn(str)->str,fn(int)->int)=(|word|word.upper(),)+(|count|count+1,)
        let twice:(fn(int)->int,fn(int)->int)=2*(|factor|factor*2,)
    "#;
    let info = ok(source);
    for (name, ty) in [
        ("item", Type::Int),
        ("word", Type::Str),
        ("count", Type::Int),
        ("factor", Type::Int),
    ] {
        let start = source.find(&format!("|{name}|")).unwrap() + 1;
        assert!(
            info.expr_types.contains(&(start..start + name.len(), ty)),
            "{name}"
        );
    }
    for expr in ["[bad]*2", "2*[bad]", "[bad]+[bad]"] {
        bad(
            &format!("fn bad(*, x:int)->int:x; let group:[fn(int)->int]={expr}"),
            "positional callback",
        );
    }
}

#[test]
fn tuple_combinations_share_one_output_budget_across_alternatives() {
    assert_eq!(
        result(r#"(if true: (1,) else: ("x",)) * 3"#),
        Type::Union(vec![
            Type::Tuple(vec![Type::Int; 3]),
            Type::Tuple(vec![Type::Str; 3])
        ])
    );
    for source in [
        r#"(if true: (1,) else: ("x",)) * 4096"#,
        r#"let x=if true: (1,)*2048 else: ("x",)*2048; x+x"#,
        "let x=if true: (1,)*2048 else: (true,)*2048; x+(1,)*2048",
        "let x=if true:(1,) else:(true,); 8191*x",
    ] {
        assert_eq!(result(source), Type::Any, "{source}");
    }
    bad("let x=if true:(1,) else:false; 8191*x", "expected type int");
}

#[test]
fn immediate_patterns_and_spreads_keep_the_original_callback_kind() {
    let source = r#"
        fn bump(n:int, /, *, step:int=1)->int:n+step
        fn twice<T>(x:T)->(T,T):(x,)*2
        fn useBoth(a:fn(int)->int,b:fn(int)->int)->int:a(1)+b(2)
    "#;
    for expr in [
        "(bump,)*2",
        "2*(bump,)",
        "(bump,)+(bump,)",
        "[bump]*2",
        "2*[bump]",
    ] {
        ok(&format!("{source} let a,b={expr}; a(1); b(1,step:2)"));
        bad(
            &format!("{source} let a,b={expr}; b(n:1)"),
            "positional-only",
        );
        ok(&format!("{source} useBoth(...({expr}))"));
    }
    for expr in ["(bad,)*2", "2*[bad]", "(bad,)+(bad,)"] {
        bad(
            &format!("{source} fn bad(*, x:int)->int:x; useBoth(...({expr}))"),
            "positional callback",
        );
    }
    ok(&format!(
        "{source} let a,b=(twice,)*2; let t:(str,str)=b(\"x\")"
    ));
    bad(
        &format!("{source} let a,b=(twice,)*2; let t:(int,int)=b(\"x\")"),
        "expected type",
    );
}
