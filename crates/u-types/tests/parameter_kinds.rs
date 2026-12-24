//! U functions, methods and paired interfaces use the same parameter slots.
use std::collections::HashMap;
use u_types::{Analysis, ArgumentMatcher, Type};

fn analyze(source: &str) -> Analysis {
    let program = u_syntax::parse("slots.u", source)
        .unwrap_or_else(|e| panic!("parse error at {}: {e}\n{source}", e.span.offset()));
    u_types::analyze(&program, "slots.u", source, &[], &HashMap::new())
}
fn ok(source: &str) -> Analysis {
    let checked = analyze(source);
    assert!(checked.errors.is_empty(), "{:?}\n{source}", checked.errors);
    checked
}
fn rejects(source: &str, part: &str) {
    let checked = analyze(source);
    assert!(
        checked.errors.iter().any(|e| e.message.contains(part)),
        "expected {part:?}, found {:?}\n{source}",
        checked.errors
    );
}

#[test]
fn variadics_have_element_contracts_and_typed_local_collections() {
    let src = r#"
fn report(x:int, /, scale:float=1, *scores:float,
          n:int=len(scores), title:str, **flags:bool)->(float,int,str,bool) {
    let values:[float]=scores
    let labels:Dict<str,bool>=flags
    scores.push(2)
    flags["visited"]=true
    (scale,n,title,flags["visited"])
}
let send=report
send(1,2,3,4,title:"ok",ready:true)
send(1,title:"ok",x:true,scores:true,flags:true)
send(...[1,2,3],...:{"n":2,"title":"ok","visible":true})
"#;
    let checked = ok(src);
    let supplied = checked
        .argument_types
        .iter()
        .filter_map(|(site, ty)| {
            (site.start >= src.find("send(1").unwrap()).then_some((&src[site.clone()], ty.clone()))
        })
        .collect::<Vec<_>>();
    assert!(supplied.contains(&("3", Type::Float)));
    assert!(supplied.contains(&("ready:true", Type::Bool)));
    assert!(supplied.contains(&("title:\"ok\"", Type::Str)));
    assert!(supplied.contains(&("x:true", Type::Bool)));
    rejects("fn f(*xs:int) { let x:int=xs }", "expected type int");
    rejects("fn f(**xs:int) { let x:int=xs }", "expected type int");
    rejects("fn f(*xs:int) { xs.push(false) }", "expected type int");
    rejects("fn f(**xs:int) { xs[1]=3 }", "expected type str");
    rejects("fn f(*xs:int,n:bool=len(xs)) {}", "expected type bool");
    rejects(
        "fn f(*xs:int,n:int=len(opts),**opts:int) {}",
        "unknown variable",
    );
}

#[test]
fn markers_and_defaults_remain_visible_through_aliases() {
    let f = "fn op(x:int, /, y:int=2, *, z:int=3, title:str) {}; let call=op;";
    ok(&format!(
        r#"{f} call(1,title:"a"); call(1,2,title:"b",z:4); call(1,y:3,title:"c")"#
    ));
    for (expr, reason) in [
        (r#"call(x:1,title:"x")"#, "positional-only"),
        (r#"call(1,2,3,title:"x")"#, "keyword-only"),
        ("call(1)", "missing required keyword-only"),
        (r#"call(1,2,y:3,title:"x")"#, "supplied more than once"),
        ("call(1,title:false)", "expected type str"),
        (r#"call(1,typo:"x")"#, "unknown named"),
    ] {
        rejects(&format!("{f} {expr}"), reason);
    }
    rejects(
        "fn f(x:int) {}; fn g(*,x:int) {}; let alias=f; alias=g",
        "parameter kinds",
    );
    rejects("fn f(x:int,/,**opts:int) {}; f(x:2)", "missing required");
    rejects(
        "fn f(x:int,/,**opts:bool) {}; f(1,x:2)",
        "expected type bool",
    );
}

#[test]
fn branch_aliases_preserve_all_call_conventions() {
    let base = "fn pos(x:int, /)->int:x; fn named(*,x:int)->int:x; let f=if true:pos else:named;";
    rejects(&format!("{base} f(1)"), "keyword-only");
    rejects(&format!("{base} f(x:1)"), "positional-only");
    rejects(
        &format!("{base} let cb:fn(int)->int=f"),
        "positional callback",
    );
    rejects(
        "fn a(*,x:int) {}; fn b(*,y:int) {}; let f=a; f=b",
        "keyword label",
    );
    let shared =
        "fn single(x:int)->int:x; fn many(*xs:int)->int:len(xs); let f=if true:single else:many;";
    ok(&format!("{shared} let cb:fn(int)->int=f; f(1); cb(2)"));
    rejects(&format!("{shared} f(1,2)"), "arguments");
}

#[test]
fn generics_and_callback_projection_use_each_variadic_element() {
    let src = r#"
fn first<T>(*items:T)->T:items[0]
fn tagged<T>(tag:str, /, **values:T)->T:values[tag]
fn sumInts(*items:int, offset:int=0, **labels:str)->int {
    let total=offset
    for item in items { total+=item }
    total
}
fn apply(f:fn(int,int)->int)->int:f(1,2)
let one:int=first(1,2)
let s:str=tagged("tag",tag:"text")
let cb:fn(int,int)->int=first
let empty:fn()->int=sumInts
let add=if true: sumInts else: sumInts
let n:int=add(...[1,2],offset:3,name:"n")+apply(sumInts)+cb(1,2)+empty()
"#;
    ok(src);
    rejects(
        "fn pick<T>(*xs:T)->T:xs[0]; pick(1,true)",
        "expected type int",
    );
    rejects(
        r#"fn pick<T>(**xs:T)->T:xs["x"]; pick(x:1,y:true)"#,
        "expected type int",
    );
    rejects(
        "fn f(*xs:int, tag:str) {}; let cb:fn(int)->()=f",
        "positional callback",
    );
    rejects(
        "fn f(**xs:int) {}; let cb:fn(int)->()=f",
        "positional callback",
    );
    rejects(
        "fn f(*xs:int) {}; let cb:fn(int,str)->()=f",
        "expected type",
    );
}

#[test]
fn methods_constructors_and_enum_receivers_keep_their_kinds() {
    ok(r#"class Scale {
        let base=1
        fn init(*xs:int, bias:int=len(xs)) { self.base=bias }
        fn calc(x:int, /, *rest:int, factor:int=self.base, **opts:bool)->int {
            factor*x+len(rest)+len(opts)
        }
    }
    let build:fn(int,int)->Scale=Scale
    let fnAlias=build(1,2).calc
    let n:int=fnAlias(3,4,5,factor:2,enabled:true)
    enum E { On fn tag(e:E, /, *values:int, title:str="")->int:len(values) }
    let count:int=On.tag(1,2,title:"ok")
    E.tag(On,1,2)
    "#);
    ok(
        "enum E { On fn get(e:E, /, x:int)->int:x }; fn id(x:int)->int:x; let f=On.get; f=id; f(x:1)",
    );
    rejects("class C {fn init(*, n:int) {}}; C(1)", "keyword-only");
    rejects(
        "class C {fn init(*, n:int) {}}; C()",
        "missing required keyword-only",
    );
    rejects(
        "class C {fn m(*values:int) {}}; C().m(false)",
        "expected type int",
    );
    rejects(
        "enum E { On fn tag(*, e:E) {} }; On.tag()",
        "instance receiver",
    );
    rejects(
        "enum E { On fn tag(*all:E) {} }; On.tag()",
        "instance receiver",
    );
    rejects(
        "enum E { On fn tag(e:E, /, *, x:int) {} }; On.tag(1)",
        "keyword-only",
    );
}

#[test]
fn ordinary_methods_cannot_be_replaced_with_more_restrictive_signatures() {
    for params in ["x:int, /", "*, x:int", "*x:int", "**x:int"] {
        rejects(
            &format!("class A {{ fn m(x:int) {{}} }}; class B:A {{ fn m({params}) {{}} }}"),
            "must be positional or named",
        );
        rejects(
            &format!(
                "interface R {{ fn m(x:int) }}; class A {{}}; impl R for A {{ fn m({params}) {{}} }}"
            ),
            "must be positional or named",
        );
    }
    rejects(
        "class A {fn m(*, x:int=1) {}}; class B:A {fn m(*, x:int) {}}",
        "must retain a default",
    );
    ok("class A {fn m(*, x:int) {}}; class B:A {fn m(*, x:int=2) {}}; B().m()");
}

#[test]
fn paired_declarations_and_reexported_calls_preserve_the_exact_contract() {
    let library = ok(r#"
pub fn choose<T>(first:T, /, *xs:T, last:bool=false, **tags:str)->T:first
pub class C {
    fn init(n:int, /, *, title:str="") {}
    fn push(*xs:int, **labels:str) {}
}"#);
    let ui =
        |text: &str| u_syntax::parse_interface("api.ui", &format!("module api\n{text}")).unwrap();
    let matching = ui(
        r#"fn choose<T>(first:T, /, *xs:T, last:bool=..., **tags:str)->T
class C {
    fn init(n:int, /, *, title:str=...)
    fn push(*xs:int, **labels:str)
}"#,
    );
    library.exports.validate_interface(&matching).unwrap();
    for different in [
        "fn choose<T>(first:T, *xs:T, last:bool=..., **tags:str)->T",
        "fn choose<T>(first:T, /, *xs:T, last:bool, **tags:str)->T",
        "class C {fn init(n:int, /, title:str=...)}",
        "class C {fn push(xs:int, **labels:str)}",
    ] {
        assert!(
            library
                .exports
                .validate_interface(&ui(different))
                .unwrap_err()
                .contains("parameter kinds")
        );
    }
    let graph = HashMap::from([("api".to_owned(), library.exports)]);
    let source = r#"use api; let pick=api.choose; let n:int=pick(1,2,last:true,note:"ok"); api.C(1).push(2,3,tag:"k")"#;
    let p = u_syntax::parse("use.u", source).unwrap();
    u_types::check_module(&p, "use.u", source, &[], &graph).unwrap();
}

#[test]
fn runtime_matcher_preserves_source_labels_and_repeats_variadic_slots() {
    use u_syntax::{ParameterKind::*, ParameterSpec};
    let specs =
        [PositionalOnly, VarPositional, KeywordOnly, VarKeyword].map(|kind| ParameterSpec {
            kind,
            optional: false,
        });
    let params = ["first", "rest", "tag", "meta"].map(|name| (name.into(), Type::Int));
    let mut slots = ArgumentMatcher::for_function(&params, &specs);
    for (label, index) in [
        (None, 0),
        (None, 1),
        (None, 1),
        (Some("tag"), 2),
        (Some("first"), 3),
        (Some("rest"), 3),
    ] {
        assert_eq!(slots.next_slot(label).unwrap(), index);
    }
    slots.finish().unwrap();
    let mut slots = ArgumentMatcher::for_function(&params, &specs);
    slots.next_slot(None).unwrap();
    assert!(slots.finish().unwrap_err().contains("keyword-only"));
}

#[test]
fn source_interfaces_require_compatible_slots_and_optional_defaults() {
    let decl = "interface Sink<T> { fn send(first:T, /, *more:T, tag:str=..., **labels:int)->T }; class C {};";
    ok(&format!(
        r#"{decl}
        impl Sink<int> for C {{
            fn send(first:int, /, *more:int, tag:str="ok", **labels:int)->int:first+len(more)+len(labels)
        }}
        let sink:Sink<int>=C()
        let x:int=sink.send(1,2,3,tag:"k",extra:4)
        sink.send(1)"#
    ));
    for (params, problem) in [
        (
            "first:int, /, *more:int, tag:str, **labels:int",
            "must retain a default",
        ),
        (
            r#"first:int, *more:int, tag:str="", **labels:int"#,
            "must be positional-only",
        ),
        (
            r#"first:int, /, more:int, *, tag:str="", **labels:int"#,
            "must be variadic positional",
        ),
        (
            r#"first:int, /, *more:int, tag:str="", labels:int"#,
            "must be variadic keyword",
        ),
    ] {
        rejects(
            &format!("{decl} impl Sink<int> for C {{fn send({params})->int:first}}"),
            problem,
        );
    }
}

#[test]
fn callable_instances_share_call_and_callback_projection() {
    let decl = "class Offset { let n=1 }; impl fn(x:int, /, *more:int, bias:int=self.n, **opts:bool)->int for Offset { x+len(more)+bias+len(opts) };";
    ok(&format!(
        "{decl} let op=Offset(); let a:int=op(1,2,3,bias:2,flag:true); let cb:fn(int,int)->int=op; cb(2,3)"
    ));
    rejects(
        &format!("{decl} Offset()(1,2,bias:false)"),
        "expected type int",
    );
    rejects(&format!("{decl} Offset()(1,flag:2)"), "expected type bool");
    rejects(
        "class C {}; impl fn(*, y:int) -> int for C { y }; let f:fn(int)->int=C()",
        "positional callback",
    );
}
