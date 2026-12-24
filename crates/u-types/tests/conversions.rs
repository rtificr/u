//! Explicit scalar conversion differs from assigning or passing a value
//! to a typed parameter. Only the linked functions get these call rules.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn analyze(source: &str) -> Analysis {
    let program = u_syntax::parse("convert.u", source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    u_types::analyze(&program, "convert.u", source, &[], &HashMap::new())
}

fn checked(source: &str) -> Analysis {
    let analysis = analyze(source);
    assert!(
        analysis.errors.is_empty(),
        "{source}\n{:?}",
        analysis.errors
    );
    analysis
}

fn returns(source: &str, expected: Type) {
    let analysis = checked(source);
    assert_eq!(analysis.expr_types.last().unwrap().1, expected, "{source}");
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
fn explicit_conversions_accept_defaults_primitives_and_dynamic_values() {
    for (name, result) in [
        ("int", Type::Int),
        ("float", Type::Float),
        ("bool", Type::Bool),
        ("str", Type::Str),
    ] {
        for arg in ["", "1", "-2.5", "false", "'12'", "dynamic"] {
            returns(
                &format!("let dynamic:any = 1; let f = {name}; f({arg})"),
                result.clone(),
            );
        }
    }
    for (source, expected) in [
        ("str((1,true))", Type::Str),
        ("bool(())", Type::Bool),
        ("bool([])", Type::Bool),
        ("str({1:[true]})", Type::Str),
        ("int('ff', 16)", Type::Int),
        ("let cast=int; cast('111',base:2)", Type::Int),
        ("let n:any='42'; int(n,base:n)", Type::Int),
        ("abs(-1)", Type::Int),
        ("let positive=abs; positive(-1.5)", Type::Float),
        ("let x:any=true; abs(x)", Type::Any),
        (
            "abs(if true:1 else:1.0)",
            Type::Union(vec![Type::Int, Type::Float]),
        ),
        (
            "let parse=if true:int else:float; parse('12')",
            Type::Union(vec![Type::Int, Type::Float]),
        ),
    ] {
        returns(source, expected);
    }
    // Annotations keep their ordinary boundary rules.
    rejects("let x:int = '10'", "expected type int");
    rejects("let y:float = false", "expected type float");
    rejects("let flag:bool = 0", "expected type bool");
}

#[test]
fn reject_arity_labels_bad_bases_and_unsupported_operands() {
    for (source, reason) in [
        ("int(value:'10')", "positional"),
        ("int(x:'10')", "unknown named"),
        ("int(base: 10)", "missing required"),
        ("int(10, base: 10)", "explicit base"),
        ("int(false, 10)", "explicit base"),
        ("int('10',true)", "expected type int"),
        ("int('10',base:2.0)", "expected type int"),
        ("int('10',10,base:2)", "more than once"),
        ("int('10',10,2)", "at most"),
        ("int([])", "int expects"),
        ("float(())", "float expects"),
        ("float(1, 2)", "at most"),
        ("float(value:1)", "positional"),
        ("bool(value:true)", "positional"),
        ("str(1,2)", "at most"),
        ("str(value:'abc')", "positional"),
        ("abs()", "missing required"),
        ("abs(1,2)", "at most"),
        ("abs(true)", "abs expects"),
        ("abs(if true: 1 else: false)", "abs expects"),
        ("let f=abs; f(value:2)", "positional"),
        ("let f=if true:int else:float; f('12', 2)", "at most"),
        ("let f=abs; f=|x:any| 1", "callable"),
        ("let cast=float; cast=int", "callable"),
        ("class Native {}; int(Native())", "int expects"),
        ("let count:int = abs(1.0)", "expected type int"),
    ] {
        rejects(source, reason);
    }
    let source = "let marker='🟣'; int('12', base: false)";
    let errors = analyze(source).errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    let span = errors[0].span;
    assert_eq!(
        &source[span.offset()..span.offset() + span.len()],
        "base: false"
    );
}

#[test]
fn primitive_names_are_lexical_values_and_still_resolve_as_types() {
    returns("let int = 'abc'; let n: int = int.len(); n + 1", Type::Int);
    returns(
        "fn abs(value:str)->str: value; abs(value:'text')",
        Type::Str,
    );
    returns("fn int(ns:[int])->int: len(ns); int(ns:[1,2])", Type::Int);
    returns("fn read(str:int)->int: str; read(1)", Type::Int);
    returns("let f=int; let int=false; f('ab',16)", Type::Int);
    returns("let x:float = float(2); x + 0.5", Type::Float);
    rejects("class int {}", "reserved type name");
    rejects("let int=3; int(2)", "not callable");
    rejects("let bool=true; let bool=false", "duplicate declaration");
    rejects("@lang('convert.int') fn cast(value:any)->int", "@lang");
}

#[test]
fn fixed_projections_retain_arity_and_valid_input_and_result_types() {
    let source = r#"
let make: fn()->int = int
let parse: fn(str,int)->int = int
let format: fn((int,str))->str = str
let nonempty: fn([int])->bool = bool
let magnitude: fn(float)->float = abs
fn apply<T,R>(x:T, op:fn(T)->R)->R: op(x)
let a:int = make()
let b:int = parse("101",2)
let c:str = format((1,"hi"))
let d:bool = nonempty([a])
let e:float = magnitude(-1.0)
let f:int = apply("42",int)
let g = abs
apply(1.5,g)
"#;
    returns(source, Type::Float);
    for source in [
        "let f:fn(int,int)->int = int",
        "let f:fn(str,bool)->int = int",
        "let f:fn(str,int,int)->int = int",
        "let f:fn([int])->float = float",
        "let f:fn()->int = abs",
        "let f:fn(bool)->int = abs",
        "let f:fn(str,str)->str = str",
    ] {
        rejects(source, "positional callback");
    }
    rejects("let f:fn(float)->int=abs", "expected type");
    rejects("let f:fn()->int=int; f(42)", "arguments");
    rejects("let f:fn(str,int)->int=int; f('1',base:10)", "positional");
    rejects("let f:fn(any)->str=str; f()", "arguments");
}

#[test]
fn ordering_key_checks_use_the_projected_element_type() {
    returns(
        "let key=abs; sorted([-1,0], key:key)",
        Type::Array(Box::new(Type::Int)),
    );
    returns(
        "sorted(['11','2'],key:int)",
        Type::Array(Box::new(Type::Str)),
    );
    returns("max('1','2',key:float)", Type::Str);
    returns("min([[3],[2]], key:str)", Type::Array(Box::new(Type::Int)));
    rejects("sorted([true,false],key:abs)", "positional callback");
    rejects("sorted([[1],[0]],key:int)", "positional callback");
    rejects("min(['11','2'],key:abs)", "positional callback");
}

#[test]
fn positional_and_keyword_expansions_preserve_binder_and_return_contracts() {
    returns("let args=('ff',16); int(...args)", Type::Int);
    returns("let xs=[1]; abs(...xs)", Type::Int);
    returns("let xs:[float]=[]; abs(...xs,-1)", Type::Int);
    returns(
        "let xs:[int]=[]; let ys:[float]=[]; abs(...xs,...ys)",
        Type::Union(vec![Type::Int, Type::Float]),
    );
    returns("let f=int; let xs=['101']; f(...xs,base:2)", Type::Int);
    rejects("int(...[true,2])", "explicit base");
    rejects("int(...['101'], ...:{'base':false})", "expected type int");
    rejects("int(...:{'base':16})", "missing required");
    rejects("int(...:['bad'])", "string-keyed mapping");
    rejects("let xs=[true]; abs(...xs)", "abs expects");
    rejects("let args=('ff',16); int(...args,base:10)", "more than once");
    let source = "int(...['11'], ...:{'base':2})";
    let analysis = checked(source);
    let contract = &analysis.call_contracts[&(0..source.len())];
    let mut matcher = contract.matcher();
    assert_eq!(matcher.next_type(None).unwrap(), &Type::Any);
    assert_eq!(matcher.next_type(Some("base")).unwrap(), &Type::Int);
    matcher.finish().unwrap();
    assert!(contract.matcher().finish().is_err());
    assert!(contract.matcher().next_type(Some("value")).is_err());
}

#[test]
fn typed_foreign_scalars_use_host_protocols_while_abs_stays_dynamic() {
    returns("use ai; let x:ai.Tensor=ai.make(); abs(x)", Type::Any);
    returns(
        "use ai; let x:ai.Scalar=ai.make(); int(x,base:x)",
        Type::Int,
    );
    returns("use ai; let x:ai.Scalar=ai.make(); float(x)", Type::Float);
    let interface =
        u_syntax::parse_interface("ai.ui", "module ai\nclass Scalar {}\nfn value()->Scalar\n")
            .unwrap();
    let source = "use ai; let x=ai.value(); let f: fn(str, ai.Scalar)->int=int; int(x,base:x); float(x); f('10',x); abs(x)";
    let p = u_syntax::parse("main.u", source).unwrap();
    let result = u_types::analyze(&p, "main.u", source, &[interface], &HashMap::new());
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.expr_types.last().unwrap().1, Type::Any);
}

#[test]
fn inferred_aliases_keep_their_call_policies_across_module_boundaries() {
    let lib = "pub const parse = int; pub let positive = abs; pub fn bool(text:str)->str:text";
    let modules = HashMap::from([("casts".into(), checked(lib).exports)]);
    let import = |source: &str| {
        let program = u_syntax::parse("consumer.u", source).unwrap();
        u_types::analyze(&program, "consumer.u", source, &[], &modules)
    };
    let result = import(
        "use casts; use casts.positive as magnitude; let n:int=casts.parse('11', base: 2); let label:str=casts.bool('hi'); magnitude(-1.5)",
    );
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.expr_types.last().unwrap().1, Type::Float);
    for source in [
        "use casts; casts.parse(10,base:2)",
        "use casts.parse; parse(value:'1')",
        "use casts; casts.positive(false)",
        "use casts.positive as magnitude; sorted(['1'],key:magnitude)",
        "use casts; casts.bool(1)",
    ] {
        let result = import(source);
        assert!(!result.errors.is_empty(), "accepted {source}");
    }
}

#[test]
fn an_open_keyword_mapping_cannot_supply_a_base_on_its_own() {
    let source = "let options: dict<str,int> = {}; int(...:options)";
    let analysis = checked(source);
    let start = source.rfind("int(").unwrap();
    let contract = &analysis.call_contracts[&(start..source.len())];
    // Empty mapping is a valid zero-argument invocation.
    assert!(contract.matcher().finish().is_ok());
    let mut matcher = contract.matcher();
    assert_eq!(matcher.next_type(Some("base")).unwrap(), &Type::Int);
    assert!(matcher.finish().is_err());
}
