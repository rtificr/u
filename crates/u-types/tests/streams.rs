//! Type contracts for the lazy prelude operations and their callback views.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn check(source: &str) -> Analysis {
    let program = u_syntax::parse("stream.u", source)
        .unwrap_or_else(|error| panic!("{error} at {} in {source}", error.span.offset()));
    u_types::analyze(&program, "stream.u", source, &[], &HashMap::new())
}

fn ok(source: &str) -> Analysis {
    let info = check(source);
    assert!(info.errors.is_empty(), "{:?}\n{source}", info.errors);
    info
}

fn result(source: &str) -> String {
    ok(source).expr_types.pop().unwrap().1.to_string()
}

fn bad(source: &str, reason: &str) {
    let info = check(source);
    assert!(
        info.errors
            .iter()
            .any(|error| error.message.contains(reason)),
        "expected {reason:?}, got {:?}\n{source}",
        info.errors
    );
}

#[test]
fn lazy_transforms_project_source_elements_into_callback_results() {
    for (source, expected) in [
        ("map(|x|x+1,range(5))", "Iterator<int>"),
        (
            "collect(map(|x,y|(y,x),[1],\"a\",strict:true))",
            "[(str, int)]",
        ),
        (
            "let f=map; f(|x,y,z|(x,y,z), \"a\", [false], range(1))",
            "Iterator<(str, bool, int)>",
        ),
        ("map(|item|item[0],{\"key\":1})", "Iterator<str>"),
        ("map(|pair|pair[1],zip([false],[1.5]))", "Iterator<float>"),
        ("fn id<T>(value:T)->T:value; map(id,[1])", "Iterator<int>"),
        (
            "fn head<T>(xs:[T])->T:xs[0]; map(head,[[true]])",
            "Iterator<bool>",
        ),
        (
            "fn pair<T,U>(x:T,y:U)->(T,U):(x,y); map(pair,[1],[false])",
            "Iterator<(int, bool)>",
        ),
        (
            "fn first(x:int, y:str=\"b\")->int:x; map(first,[1])",
            "Iterator<int>",
        ),
        (
            "fn first(x:int, y:str=\"b\")->int:x; map(first,[1],[\"a\"])",
            "Iterator<int>",
        ),
        (
            "fn all(*xs:int)->int:len(xs); map(all,[1],[2],[3])",
            "Iterator<int>",
        ),
        (
            "class F {}; impl fn(x:int)->str for F:str(x); map(F(),[1])",
            "Iterator<str>",
        ),
        (
            "class Box<T> {fn init(item:T){}}; map(Box,[1])",
            "Iterator<Box<int>>",
        ),
        ("map(str,[false])", "Iterator<str>"),
        ("map(len, [[1]])", "Iterator<int>"),
        ("map(abs, [1.0])", "Iterator<float>"),
        ("map(next, [range(3)])", "Iterator<int>"),
        ("map(iter, [[1]])", "Iterator<Iterator<int>>"),
        ("map(collect, [[1]])", "Iterator<[int]>"),
        ("map(zip, [[1]], [\"a\"])", "Iterator<Iterator<(int, str)>>"),
        ("filter((),[0,2])", "Iterator<int>"),
        ("filter(|x|x+1, [1])", "Iterator<int>"),
        ("let keep=filter; keep(str,[true])", "Iterator<bool>"),
        ("filter(|x|(), {\"a\":1})", "Iterator<(str, int)>"),
        ("filter((), (1,\"a\"))", "Iterator<int | str>"),
        ("let it=filter((),[false]); map(|b|!b,it)", "Iterator<bool>"),
        ("use host; map(host.transform,host.items)", "Iterator<any>"),
        ("use host; filter(host.ready, [true])", "Iterator<bool>"),
        (
            "use host; map(|a,b|b,host.values,[false])",
            "Iterator<bool>",
        ),
        (
            "fn* source()->Iterator<int>{ yield 1 }; map(|n|n+1,source())",
            "Iterator<int>",
        ),
        (
            "class Rows {}; impl Iterable<int> for Rows {fn iter()->Iterator<int>:range(3)}; map(|n|n,Rows())",
            "Iterator<int>",
        ),
    ] {
        assert_eq!(result(source), expected, "{source}");
    }
}

#[test]
fn cursors_and_sentinel_producers_are_distinct_from_iterables() {
    for (source, expected) in [
        ("next(range(1))", "int"),
        ("range(1).next()", "Option<int>"),
        ("let pull=next; pull(iter(\"abc\"),\"x\")", "str"),
        ("next(iter([true]),())", "bool | ()"),
        ("next(iter([1]),false)", "int | bool"),
        (
            "fn* lines()->Iterator<str>{yield \"ok\"}; next(lines())",
            "str",
        ),
        (
            "class Cursor {}; impl Iterator<bool> for Cursor {fn next()->Option<bool>:None}; class Child:Cursor {}; next(Child())",
            "bool",
        ),
        (
            "fn pop<T>(it:Iterator<T>)->T:next(it); pop(iter([true]))",
            "bool",
        ),
        ("iter(|| 42,())", "Iterator<int>"),
        ("let make=iter; make(|| \"ok\", \"\")", "Iterator<str>"),
        (
            "fn read(x:int=1,*,scale:int=1)->int:x*scale; iter(read,0)",
            "Iterator<int>",
        ),
        (
            "class F {}; impl fn()->bool for F:true; iter(F(),false)",
            "Iterator<bool>",
        ),
        (
            "let xs=range(4); iter(xs.next,None)",
            "Iterator<Option<int>>",
        ),
        ("use host; iter(host.read,\"\")", "Iterator<any>"),
        ("use host; next(host.cursor)", "any"),
        ("next(iter(zip([1],[true])))", "(int, bool)"),
        ("iter(1,raise \"stop\")", "never"),
        ("map(|x|x,raise \"stop\")", "never"),
    ] {
        assert_eq!(result(source), expected, "{source}");
    }
    for expr in ["[1]", "\"abc\"", "1", "(1,2)", "{\"x\":1}", "()", "false"] {
        bad(&format!("next({expr})"), "next expects an iterator");
    }
    bad(
        "class C {fn next()->Option<int>:None}; next(C())",
        "iterator",
    );
    bad(
        "class C {}; impl Iterable<int> for C {fn iter()->Iterator<int>:range(4)}; next(C())",
        "iterator",
    );
    bad("let c=if true: range(1) else: [2]; next(c)", "iterator");
    bad("let x:int=next(range(1),false)", "expected type int");
}

#[test]
fn implicit_inputs_are_inferred_once_through_aliases_and_compositions() {
    let source = r#"
        let transform=map
        let keep=filter
        let a=transform(|left,right|(left,right),[1],["a"])
        let b=keep(|pair|pair[1],a)
        let c=map(|row|row[0],b)
        next(c)
    "#;
    let info = ok(source);
    for (name, expected) in [
        ("left", "int"),
        ("right", "str"),
        ("pair", "(int, str)"),
        ("row", "(int, str)"),
    ] {
        let start = source.find(name).unwrap();
        let found = info
            .expr_types
            .iter()
            .filter(|(site, _)| *site == (start..start + name.len()))
            .map(|(_, ty)| ty.to_string())
            .collect::<Vec<_>>();
        assert_eq!(found, [expected], "{name}");
    }
    assert_eq!(info.expr_types.last().unwrap().1, Type::Int);
    bad("map(|n|n.upper(),[1])", "int has no member");
    bad("filter(|x|x.lower(),[true])", "bool has no member");
    ok("fn copied<T>(items:[T])->Iterator<T>:map(|x|x,items)");
}

#[test]
fn direct_aliases_preserve_call_modes_and_bad_inputs_are_local() {
    for (source, reason) in [
        ("map()", "missing required"),
        ("map(str)", "missing required"),
        ("map(str,7)", "not iterable"),
        ("map(str,[1],false)", "not iterable"),
        ("map(str,[1],strict:1)", "expected type bool"),
        ("map(str,[1],args:1)", "unknown named"),
        ("map(function:str,items:[1])", "positional-only"),
        ("map(|a,b|a,[1])", "positional callback"),
        ("map(|x|x,[1],[2])", "positional callback"),
        ("map(|x:str|x,[1])", "positional callback"),
        ("map((),[1])", "positional callback"),
        ("map(len,[1])", "positional callback"),
        ("fn f(*,x:int)->int:x; map(f,[1])", "positional callback"),
        (
            "fn f(x:int,*,k:int)->int:x; map(f,[1])",
            "positional callback",
        ),
        (
            "fn f(*xs:int)->int:1; map(f,[1],[false])",
            "positional callback",
        ),
        (
            "fn f<T>(a:T,b:T)->T:a; map(f,[1],[false])",
            "positional callback",
        ),
        ("filter((),1)", "not iterable"),
        ("filter(1,[1])", "positional callback"),
        ("filter(||true,[1])", "positional callback"),
        ("filter(|k:str|k,[1])", "positional callback"),
        ("filter(predicate:(),items:[1])", "positional"),
        ("next()", "missing required"),
        ("next(range(1),fallback:2)", "positional"),
        ("next(range(1),2,3)", "at most 2"),
        ("iter(1)", "not iterable"),
        ("iter([1],0)", "positional callback"),
        ("iter(|x|x,0)", "positional callback"),
        ("iter(||1,sentinel:0)", "positional"),
        ("iter(||1,0,1)", "at most 2"),
        ("let m=map; m(str,[1],strict:1)", "expected type bool"),
        ("let m=map; m=filter", "stream contract"),
        ("let i=iter; i=next", "stream contract"),
        (
            "let it:Iterator<str>=map(|x|x,[1])",
            "expected type Iterator<str>",
        ),
    ] {
        bad(source, reason);
    }
}

#[test]
fn explicit_callback_projections_and_shadowing_follow_ordinary_rules() {
    ok(r#"
        let transform:fn(fn(int)->str,[int])->Iterator<str>=map
        let pairs:fn(fn(int,str)->bool,[int],str)->Iterator<bool>=map
        let keep:fn(fn(int)->int,[int])->Iterator<int>=filter
        let truthy:fn((),[int])->Iterator<int>=filter
        let step:fn(Iterator<int>)->int=next
        let read:fn(Iterator<int>,int)->int=next
        let loop:fn(fn()->int,str)->Iterator<int>=iter
        let direct:fn([int])->Iterator<int>=iter
        transform(str,[1])
        pairs(|x,y|x==len(y),[1],"x")
        read(range(2),100)
    "#);
    for source in [
        "let m:fn(fn(int)->str)->Iterator<str>=map",
        "let m:fn(fn(int)->str,[str])->Iterator<str>=map",
        "let f:fn(fn(str)->bool,[int])->Iterator<int>=filter",
        "let p:fn([int])->int=next",
        "let i:fn(fn(int)->str,str)->Iterator<str>=iter",
    ] {
        bad(source, "positional callback");
    }
    bad(
        "let m:fn(fn(int)->str,[int])->Iterator<int>=map",
        "expected type",
    );
    bad(
        "let f:fn(fn(int)->str,[int])->Iterator<str>=map; f(str,[1],strict:true)",
        "positional",
    );
    bad(
        "let f:fn(fn(int)->str,[int])->Iterator<str>=map; f(str,[1],[2])",
        "expected 2 arguments",
    );
    assert_eq!(result("fn map(x:int)->bool:true; map(1)"), "bool");
    assert_eq!(
        result("fn f()->int {let next=|x:int|x+1; next(2)}; f()"),
        "int"
    );
    assert_eq!(result("Some(1).map(|x|x+1)"), "Option<int>");
    assert_eq!(result("let xs=[1]; xs.iter().next()"), "Option<int>");
}

#[test]
fn fixed_and_open_spreads_retain_known_contracts() {
    for (source, expected) in [
        ("map(str,...([1],),...:{\"strict\":true})", "Iterator<str>"),
        (
            "let args=([1],[true]); map(|x,y|(x,y), ...args)",
            "Iterator<(int, bool)>",
        ),
        ("let rows=[[1],[2]]; map(|x,y|x+y,...rows)", "Iterator<int>"),
        (
            "let rows=[[1]]; map(|x,y|(x,y),...rows,[false])",
            "Iterator<(int, bool)>",
        ),
        ("let rows=[[1]]; filter(|x|x,...rows)", "Iterator<int>"),
        (
            "let flags={\"strict\":true}; map(str,[1],...:flags)",
            "Iterator<str>",
        ),
        ("next(...(range(2),false))", "int | bool"),
        ("iter(...(|| \"x\", \"\"))", "Iterator<str>"),
        (
            "fn f(a:int,/,b:int=1)->int:a+b; map(...(f,[1]))",
            "Iterator<int>",
        ),
    ] {
        assert_eq!(result(source), expected, "{source}");
    }
    bad("let xs=[1]; map(str,...xs)", "not iterable");
    bad("let rows=[[1]]; map(str,...rows,42)", "not iterable");
    bad(
        "let flags={\"strict\":0}; map(str,[1],...:flags)",
        "expected type bool",
    );
    bad(
        "map(str,[1],...:{\"strict\":true},...:{\"strict\":false})",
        "duplicate",
    );
    bad("next(...([1],0))", "iterator");
}

#[test]
fn fixed_spreads_check_callback_inputs_once_and_keep_the_source_type() {
    for (source, expected) in [
        ("map(...(|n|n,[1]))", "Iterator<int>"),
        ("map(...[|x|x,[\"u\"]])", "Iterator<str>"),
        ("map(...(|x,y|(x,y),),[1],[false])", "Iterator<(int, bool)>"),
        ("let f=map; f(...(|x,y|y,[1]),[false])", "Iterator<bool>"),
        ("filter(...(|x|x+1,[1]))", "Iterator<int>"),
    ] {
        assert_eq!(result(source), expected, "{source}");
    }
    bad("filter(...(|x|x.lower(),[true]))", "bool has no member");
    bad("map(...(|x|x.upper(),[1]))", "int has no member");

    let source = "map(...(|item|item,[1]))";
    let analysis = ok(source);
    let spread = source.find('(').unwrap() + 4..source.len() - 1;
    let found: Vec<_> = analysis
        .expr_types
        .iter()
        .filter(|(site, _)| *site == spread)
        .collect();
    assert_eq!(found.len(), 1);
    assert!(matches!(&found[0].1, Type::Tuple(items)
        if matches!(&items[0], Type::Function{params,result} if params[0].1 == Type::Int && **result == Type::Int)));
    let offset = source.find("item").unwrap();
    assert_eq!(
        analysis
            .expr_types
            .iter()
            .filter(|(span, _)| span.start == offset)
            .count(),
        1
    );
}

#[test]
fn cursor_exhaustion_and_callback_branches_preserve_never_and_generics() {
    for (source, expected) in [
        ("iter(|| raise \"done\",())", "Iterator<never>"),
        ("next(iter(|| raise \"done\",()))", "never"),
        ("next(iter(|| raise \"done\",()),true)", "bool"),
        ("fn fresh<T>()->[T]:[]; iter(fresh,())", "Iterator<[any]>"),
        (
            "fn empty<T>(i:int)->[T]:[]; map(empty,[1])",
            "Iterator<[any]>",
        ),
        (
            "fn a(x:int)->int:x; fn b(x:int)->str:str(x); map(if true:a else:b,[1])",
            "Iterator<int | str>",
        ),
        (
            "let pred=if true: () else: |x:int| x; filter(pred,[1])",
            "Iterator<int>",
        ),
        ("use host; next(iter(host.rows),0)", "any | int"),
        ("map(filter, [()], [[1]])", "Iterator<Iterator<int>>"),
    ] {
        assert_eq!(result(source), expected, "{source}");
    }
    bad(
        "fn a(x:int)->int:x; fn b(x:str)->str:x; map(if true:a else:b,[1])",
        "positional callback",
    );
}

#[test]
fn checked_host_functions_keep_declared_results_and_positional_rules() {
    let host = u_syntax::parse_interface(
        "host.ui",
        r#"
        module host
        class Rows {}
        fn source()->Rows
        fn transform(value:int, multiplier:int=...)->str
        fn read()->float
        fn keyword(*,x:int)->int
    "#,
    )
    .unwrap();
    for (expression, expected) in [
        ("map(host.transform,[1])", Some("Iterator<str>")),
        ("map(host.transform,host.source())", Some("Iterator<str>")),
        ("iter(host.read,0.0)", Some("Iterator<float>")),
        (
            "filter(host.transform,host.source())",
            Some("Iterator<any>"),
        ),
        ("next(host.source())", Some("any")),
        ("map(host.keyword,[1])", None),
        ("iter(host.transform,\"\")", None),
    ] {
        let source = format!("use host; {expression}");
        let tree = u_syntax::parse("stream.u", &source).unwrap();
        let analysis = u_types::analyze(
            &tree,
            "stream.u",
            &source,
            std::slice::from_ref(&host),
            &HashMap::new(),
        );
        match expected {
            Some(ty) => {
                assert!(
                    analysis.errors.is_empty(),
                    "{expression} {:?}",
                    analysis.errors
                );
                assert_eq!(
                    analysis.expr_types.last().unwrap().1.to_string(),
                    ty,
                    "{expression}"
                );
            }
            None => assert!(
                analysis
                    .errors
                    .iter()
                    .any(|error| error.message.contains("positional callback")),
                "{expression} {:?}",
                analysis.errors
            ),
        }
    }
}

#[test]
fn bound_wide_stream_projections_and_diagnostics() {
    let prefix = "fn count(*items:int)->int:len(items); map(count";
    let wide = format!("{prefix}{})", ",[1]".repeat(8190));
    assert_eq!(result(&wide), "Iterator<int>");
    let too_wide = format!("{prefix}{})", ",[1]".repeat(8191));
    bad(&too_wide, "nesting or size limit");
    let invalid = format!("map(str{})", ",0".repeat(256));
    assert_eq!(check(&invalid).errors.len(), 64);
}

#[test]
fn optional_positions_and_callable_prefixes_of_open_spreads() {
    for (source, expected) in [
        (
            "fn f(x:int,b:bool=false)->int:x; let rows=[[1]]; map(f,...rows,[true])",
            "Iterator<int>",
        ),
        (
            "fn f<T>(x:T,b:any=())->T:x; let rows=[[1]]; map(f,...rows,[true])",
            "Iterator<bool | int>",
        ),
        (
            "fn f(x:int,*more:bool)->int:x; let rows=[[1]]; map(f,...rows,[true])",
            "Iterator<int>",
        ),
        (
            "let rows=[[[1]]]; map(zip,...rows)",
            "Iterator<Iterator<any>>",
        ),
        (
            "fn f(x:int)->str:str(x); let callbacks=[f]; map(...callbacks,[1])",
            "Iterator<str>",
        ),
        ("let maybe:[int]=[]; map(...maybe,str,[1])", "Iterator<str>"),
        (
            "fn f(x:int)->str:str(x); let args=[f,[1]]; map(...args)",
            "Iterator<any>",
        ),
    ] {
        assert_eq!(result(source), expected, "{source}");
    }
    bad("let xs=[1]; map(...xs)", "positional callback");
    bad("use host; map(...host.inputs, 0)", "not iterable");
    bad("let xs=[str]; map(...xs)", "at least one iterable");
    bad(
        "fn f(x:int,b:bool=false)->int:x; let rows=[[1]]; map(f,...rows,[\"x\"])",
        "positional callback",
    );
    bad(
        "fn f(x:int)->str:str(x); let callbacks=[f]; map(...callbacks,[true])",
        "positional callback",
    );
    bad("iter(1)", "value of type int is not iterable");
}

#[test]
fn native_callbacks_keep_exact_numeric_slots_without_changing_u_widening() {
    let c = r#"extern c "fixture" { fn read(x:float)->int };"#;
    assert_eq!(result(&format!("{c} map(read,[1.0])")), "Iterator<int>");
    bad(&format!("{c} map(read,[1])"), "positional callback");
    bad(
        &format!("{c} let f=read; filter(f,range(2))"),
        "positional callback",
    );
    assert_eq!(
        result("fn read(x:float)->float:x; map(read,[1])"),
        "Iterator<float>"
    );
}

#[test]
fn native_callbacks_check_the_original_abi_before_projection() {
    let c = r#"extern c "fixture" { fn read(x:float)->int fn count(x:int)->int };"#;
    for projection in ["fn(float)->int", "fn(any)->int"] {
        let prefix = format!("{c} let through:{projection}=read;");
        assert_eq!(result(&format!("{prefix} through(1.0)")), "int");
        assert_eq!(
            result(&format!("{prefix} map(through,[1.0])")),
            "Iterator<int>"
        );
        bad(&format!("{prefix} through(1)"), "exact type float");
        bad(&format!("{prefix} map(through,[1])"), "positional callback");
    }
    for projection in [
        "let through:fn(int)->int=read; map(through,[1])",
        "let through:fn(int)->int=count; through=read",
        "let through:fn(int)->int=if true:count else:read",
        "fn apply(f:fn(int)->int)->int:f(1); apply(read)",
        "fn apply<T>(f:fn(T)->int,x:T)->int:f(x); apply(read,1)",
    ] {
        bad(&format!("{c} {projection}"), "positional callback");
    }
    ok(&format!(
        "{c} fn apply<T>(f:fn(T)->int,x:T)->int:f(x); apply(read,1.0)"
    ));
    ok("fn widen(n:float)->float:n; let f:fn(int)->float=widen; f(1)");
}
