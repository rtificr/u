//! Dictionary lookup, insertion and bulk mutation preserve the bound key
//! and value types across aliases, spreads and positional callbacks.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn analyze(source: &str) -> Analysis {
    let program = u_syntax::parse("get.u", source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    u_types::analyze(&program, "get.u", source, &[], &HashMap::new())
}

fn result(source: &str) -> Type {
    let mut analysis = analyze(source);
    assert!(
        analysis.errors.is_empty(),
        "{source}\n{:?}",
        analysis.errors
    );
    analysis.expr_types.pop().unwrap().1
}

fn rejects(source: &str, reason: &str) {
    let analysis = analyze(source);
    assert!(
        analysis.errors.iter().any(|e| e.message.contains(reason)),
        "{source}\nexpected {reason}, got {:?}",
        analysis.errors
    );
}

#[test]
fn setdefault_and_update_preserve_storage_types_for_aliases_and_callbacks() {
    let source = r#"
const d:dict<str,float>={"a":1.0}
let merge=d.update
let ensure=d.setdefault
merge({"a":2})
merge([("b",3),("c",4.0)])
merge([["d",5],["e",6.0]])
merge(...([["f",7]],))
merge(("t",n) for n in range(2))
let mapping:fn(dict<str,int>)->()=merge
let rows:fn([(str,int)])->()=merge
let default_value:fn(str,int)->float=ensure
let clear:fn()->()=d.clear
let a=ensure("g",1)
let b=default_value("h",2)
let c=ensure(...("i",3))
let done=clear()
(a,b,c,done)
"#;
    assert_eq!(result(source).to_string(), "(float, float, float, ())");
    assert_eq!(
        result(
            r#"fn ensure<T>(d:dict<str,T>,v:T)->T:d.setdefault("a",v); ensure({"a":true},false)"#
        ),
        Type::Bool
    );
    assert_eq!(
        result(r#"class Other {fn update(x:int)->int:x}; Other().update(x:1)"#),
        Type::Int
    );
}

#[test]
fn dictionary_writes_reject_wrong_shapes_invalid_keys_and_incompatible_callbacks() {
    for (call, reason) in [
        ("d.setdefault(1,2)", "expected type str"),
        ("d.setdefault(\"a\",false)", "expected type int"),
        ("d.setdefault(\"a\")", "arguments"),
        ("d.setdefault(\"a\",default:1)", "positional"),
        ("d.update()", "arguments"),
        ("d.update(items:d)", "positional"),
        ("d.update([1])", "key-value pairs"),
        ("d.update([(\"a\",1,true)])", "key-value pairs"),
        ("d.update([[\"k\"]])", "key-value pairs"),
        ("d.update([[1,\"a\"]])", "expected type"),
        ("d.update({\"a\":false})", "expected type"),
        ("d.update((n,n) for n in range(2))", "expected type"),
        ("d.update(1)", "not iterable"),
        ("d.clear(1)", "arguments"),
        ("let merge=d.update; merge(...([(1,2)],))", "expected type"),
        ("let f:fn([(int,int)])->()=d.update", "positional callback"),
        ("let f:fn(str,int)->bool=d.setdefault", "expected type"),
        ("let f:fn(int)->()=d.clear", "expected type"),
    ] {
        rejects(&format!(r#"let d={{"k":1}}; {call}"#), reason);
    }
    for call in ["d.setdefault([],1)", "d.update([(1.5,2)])"] {
        rejects(
            &format!("let d:dict<any,int>={{}}; {call}"),
            "dictionary keys",
        );
    }
    rejects(
        "let f:fn(float,int)->any={}.setdefault",
        "positional callback",
    );
    rejects(
        "let f:fn([(float,int)])->()={}.update",
        "positional callback",
    );
}

#[test]
fn reassigning_an_iterable_method_preserves_its_accepted_row_shapes() {
    let helpers = r#"
        let d={"a":1}
        let rows:[(str,int)]=[]
        fn nominal(items:Iterable<(str,int)>) {}
    "#;
    for change in [
        "let merge=d.update; merge=nominal",
        "let add=rows.extend; add=nominal",
        "let merge=d.update; merge=rows.extend",
        "let add=rows.extend; add=d.update",
    ] {
        rejects(&format!("{helpers} {change}"), "iterable input contract");
    }
    assert_eq!(
        result(&format!(
            r#"{helpers}
            let merge=d.update
            merge={{"b":2}}.update
            merge([["c",3]])
            let add=rows.extend
            add=[("d",4)].extend
            let apply:fn([(str,int)])->()=add
            apply=merge
            apply([("e",5)])
            "#
        )),
        Type::Unit
    );
}

#[test]
fn dictionary_fallback_joins_the_value_and_argument_like_if_else() {
    for (stored, fallback) in [
        ("1", "2"),
        ("1", "2.5"),
        ("1", "false"),
        ("()", "()"),
        ("()", "true"),
        ("1", "()"),
        ("unit", "dynamic"),
        ("dynamic", "1"),
        ("2", "dynamic"),
        ("[true]", "[false]"),
        ("Some(4)", "None"),
        ("Some(())", "None"),
        ("(2,true)", "(3,false)"),
        ("&cell", "&other"),
    ] {
        let prefix = "let cell=0; let other=1; let dynamic:any=true; let unit=();";
        let actual = result(&format!(
            r#"{prefix} let d={{"k":{stored}}}; d.get("k",{fallback})"#
        ));
        let expected = result(&format!(
            "{prefix} if true {{ {stored} }} else {{ {fallback} }}"
        ));
        assert_eq!(actual, expected, "{stored}, {fallback}");
    }
    assert_eq!(result(r#"{"k":1}.get("k")"#), Type::Any);
    assert_eq!(
        result(r#"{"k":1}.getOption("k")"#).to_string(),
        "Option<int>"
    );
    assert_eq!(result(r#"let d:any={"k":1}; d.get("k",true)"#), Type::Any);
    assert_eq!(result(r#"use host; host.get("k",true)"#), Type::Any);
    assert_eq!(
        result(r#"class C {fn get(key:str, fallback:int)->str:key}; C().get("a",3)"#),
        Type::Str
    );
}

#[test]
fn bound_methods_keep_owner_types_in_aliases_joins_and_callback_projections() {
    assert_eq!(result(r#"let read={"x":1}.get; read("x",0)"#), Type::Int);
    assert_eq!(
        result(r#"fn read<T>(d:dict<str,T>,k:str,v:T)->T: d.get(k,v); read({"x":true},"x",false)"#),
        Type::Bool
    );
    let projected =
        result(r#"let read=if true { {"a":1}.get } else { {"a":false}.get }; read("a",0)"#);
    assert_eq!(projected, Type::Union(vec![Type::Int, Type::Bool]));
    assert_eq!(
        result(
            r#"
let d={"x":1}
let one:fn(str)->any=d.get
let two:fn(str,int)->int=d.get
fn apply(f:fn(str,int)->int)->int: f("missing",0)
(one("missing"),two("x",0),apply(d.get))
"#
        ),
        Type::Tuple(vec![Type::Any, Type::Int, Type::Int])
    );
    rejects(r#"let f:fn(str,bool)->int={"x":1}.get"#, "expected type");
    rejects(r#"let f:fn(int,int)->int={"x":1}.get"#, "expected type");
    rejects(r#"let f:fn()->any={"x":1}.get"#, "positional callback");
    rejects(
        r#"let f:fn(str,int,int)->int={"x":1}.get"#,
        "positional callback",
    );
    rejects(r#"let f:fn(float,int)->any={}.get"#, "positional callback");
    rejects(r#"let f:fn(str,int)->int={"x":1}.get; f("x")"#, "arguments");
}

#[test]
fn reassigning_an_inferred_method_preserves_its_fallback_contract() {
    rejects(
        r#"let f={"x":1}.get; f={"x":true}.get; let n:int=f("x",0)"#,
        "fallback contract",
    );
    rejects(
        r#"fn one(key:str)->any: (); let f={"x":1}.get; f=one; f("x",0)"#,
        "fallback contract",
    );
    assert_eq!(
        result(r#"let f={"x":1}.get; f={"x":2}.get; f("x",0)"#),
        Type::Int
    );
    // A fixed positional view and an explicit dynamic binding advertise
    // their own contracts, independent of the selected dictionary.
    assert_eq!(
        result(r#"let f:fn(str,int)->any={"x":1}.get; f={"x":true}.get; f("x",0)"#),
        Type::Any
    );
    assert_eq!(
        result(r#"let f:any={"x":1}.get; f={"x":true}.get; f("x",0)"#),
        Type::Any
    );
}

#[test]
fn positional_and_spread_calls_preserve_key_checks_and_dynamic_arity() {
    for (call, expected) in [
        (r#"d.get(...("k",4))"#, Type::Int),
        (
            r#"d.get(...["k",true])"#,
            Type::Union(vec![Type::Int, Type::Bool]),
        ),
        (r#"d.get(...args)"#, Type::Int),
        (r#"d.get(...["k"])"#, Type::Any),
        (r#"d.get(...keys)"#, Type::Any),
        (r#"d.get("x",...values)"#, Type::Any),
        (r#"d.get(...keys,"x",4)"#, Type::Int),
    ] {
        let source =
            format!(r#"let d={{"x":1}};let args=("x",4);let keys=["x"];let values=[3];{call}"#);
        assert_eq!(result(&source), expected, "{call}");
    }
    for (source, reason) in [
        (r#"{"x":1}.get()"#, "missing required"),
        (r#"{"x":1}.get("x",1,2)"#, "at most 2"),
        (r#"{"x":1}.get(key:"x")"#, "positional"),
        (r#"{"x":1}.get("x",fallback:3)"#, "positional"),
        (r#"{"x":1}.get("x",...:{"fallback":3})"#, "positional"),
        (r#"{"x":1}.getOption("x",3)"#, "arguments"),
        (r#"{"x":1}.get(true,3)"#, "expected type str"),
        (r#"{"x":1}.get(...(true,"x"))"#, "expected type str"),
        (
            r#"let bad=[true]; {"x":1}.get(...bad)"#,
            "expected type str",
        ),
        (r#"{}.get(1.0,3)"#, "dictionary keys"),
        (r#"let d:dict<any,int>={}; d.get([],3)"#, "dictionary keys"),
        (r#"let n:int={"x":1}.get("x",false)"#, "expected type"),
    ] {
        rejects(source, reason);
    }
}

#[test]
fn empty_literals_preserve_collection_storage_through_get() {
    let source = r#"
        let d:dict<str,[int]>={"a":[1]}
        let alias=d.get
        d.get("a",[])[0]=5
        let item=&alias("a",[])[0]
        *item+=1
        d.get(...("a",[]))[0] *= 2
        let nested:dict<int,dict<str,[int]>>={1:d}
        nested.get(1,{})["extra"]=[4]
        let slot=&nested.get(1,{}).get("a",[])[0]
        (item,slot,d.get("a",[]),nested.get(1,{}))
    "#;
    assert_eq!(
        result(source).to_string(),
        "(&int, &int, [int], dict<str, [int]>)"
    );
    let info = analyze(source);
    for (literal, expected) in [("[]", "[int]"), ("{}", "dict<str, [int]>")] {
        let contexts = info
            .argument_types
            .iter()
            .filter(|(span, _)| &source[span.clone()] == literal)
            .map(|(_, ty)| ty.to_string())
            .collect::<Vec<_>>();
        assert!(
            !contexts.is_empty() && contexts.iter().all(|ty| ty == expected),
            "{literal}: {contexts:?}"
        );
    }
    assert_eq!(
        result(r#"fn get<T>(d:dict<str,[T]>)->[T]:d.get("k",[]); get({"a":[true]})"#).to_string(),
        "[bool]"
    );
    rejects(
        r#"let d={"a":[1]}; d.get("a",[])[0]=false"#,
        "expected type int",
    );
    rejects(
        r#"let d={"a":{1:true}}; d.get("a",{})["wrong"]=true"#,
        "expected type int",
    );
}

#[test]
fn only_fresh_matching_empty_fallbacks_can_borrow_the_stored_shape() {
    let d = r#"let d={"a":[1]}; let other=[]; let inputs=("a",[]);"#;
    for fallback in [
        "other",
        "[false]",
        "inputs[1]",
        "if true: [] else: []",
        "[] * 2",
    ] {
        rejects(
            &format!(r#"{d} d.get("a",{fallback})[0]=5"#),
            "writable place",
        );
    }
    rejects(
        r#"let d={"a":{1:true}}; let fallback={}; d.get("a",fallback)[1]=true"#,
        "writable place",
    );
    for fallback in ["{}", "[true]", "other", "()", r#""""#] {
        let expected = result(&format!("{d} if true: [1] else: {fallback}"));
        assert_eq!(result(&format!(r#"{d} d.get("a",{fallback})"#)), expected);
    }
    assert_eq!(result(r#"let d={"a":[1]}; d.get("a")"#), Type::Any);
    assert_eq!(
        result(r#"let d={"a":[1]}; d.getOption("a")"#).to_string(),
        "Option<[int]>"
    );
}
