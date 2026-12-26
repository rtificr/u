//! Qualified and receiver-style calls use the ordinary call checker.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn analyze(text: &str) -> Analysis {
    let ast = u_syntax::parse("calls.u", text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    u_types::analyze(&ast, "calls.u", text, &[], &HashMap::new())
}

fn result(text: &str, expected: Type) {
    let checked = analyze(text);
    assert!(checked.errors.is_empty(), "{:?}\n{text}", checked.errors);
    assert_eq!(checked.expr_types.last().unwrap().1, expected, "{text}");
}

fn reject(text: &str, message: &str) {
    let checked = analyze(text);
    assert!(
        checked.errors.iter().any(|e| e.message.contains(message)),
        "{:?}\n{text}",
        checked.errors
    );
}

#[test]
fn qualified_methods_accept_values_or_explicit_references_and_check_the_owner() {
    result(
        r#"
class Row {
    let n = 1
    fn add(delta: int = 1) -> int { self.n += delta; self.n }
}
let r = Row()
let local = Row::add(r)
let live = Row::add(&r, delta: 2)
let f = Row::add
let stored = [f]
let callback: fn(&Row, int) -> int = Row::add
stored[0](&r) + callback(&r, 5) + local + live
"#,
        Type::Int,
    );
    reject(
        "class A { fn count()->int:1 }; class B { fn count()->int:2 }; A::count(B())",
        "receiver",
    );
    reject("class A { let n = 2 }; A::n(A())", "no method");
    reject("class A { fn f() {} }; A::f()", "receiver");
    reject(
        "class A { fn f() {} }; let a = A(); a::f(a)",
        "expected a type",
    );
    reject(
        "class A { fn f() {} }; A::f(self: A())",
        "positional receiver",
    );
}

#[test]
fn qualified_generic_and_core_methods_retain_the_receivers_contract() {
    result(
        r#"
class Box<T> {
    fn init(value: T) {}
    fn echo(value: T) -> T: value
}
let box: Box<str> = Box("abc")
let xs = ["b", "a"]
let order = Array::asSorted
let first = order(&xs, key: |word| word.len())[0]
Array::push(&xs, first)
let table = {"a": first}
let name = Dict::getOr(table, "a", "none")
str::toUppercase(Box::echo(box, name))
"#,
        Type::Str,
    );
    reject("Array::push([1], true)", "expected type int");
    reject("Array::len(1)", "receiver");
    reject("Dict::getOr({1: 2}, 1, false)", "expected type int");
    reject("class Point {}; Array::toSorted([Point()])", "key");
    reject("Array::sort([1], reverse: 3)", "bool");
    reject("Array::sort([1], key: |x| x.unknown())", "unknown");
}

#[test]
fn qualified_methods_project_each_possible_receiver_before_joining_the_results() {
    let array = |ty| Type::Array(Box::new(ty));
    let rows = array(Type::Union(vec![array(Type::Int), array(Type::Str)]));
    for source in [
        "[[1,2], []].iter().map(Array::len).collect()",
        r#"[[1], ["u"]].map(Array::len).collect()"#,
        r#"let fs=[Array::len]; [[1], ["u"]].iter().map(fs[0]).collect()"#,
    ] {
        result(source, array(Type::Int));
    }
    result(
        r#"[{"a": 1}, {}].iter().map(Dict::isEmpty).collect()"#,
        array(Type::Bool),
    );
    for source in [
        r#"[[1], ["u"]].filter(Array::isEmpty).collect()"#,
        r#"[[1], ["u"]].sorted(key: Array::len)"#,
        r#"let rows=[[1], ["u"]]; rows.sort(key: Array::len); rows"#,
        r#"[[1], ["u"]].map(Array::asReversed).collect()"#,
    ] {
        result(source, rows.clone());
    }
    let mixed = r#"let row=if true { [1] } else { ["u"] };"#;
    result(&format!("{mixed} Array::len(row)"), Type::Int);
    result(&format!("{mixed} Array::len(&row)"), Type::Int);
    let scalar = Type::Union(vec![Type::Int, Type::Str]);
    result(&format!("{mixed} Array::removeAt(&row, 0)"), scalar.clone());
    result(
        r#"let take=Array::removeAt; [[1], ["u"]].map(take,[0,0]).collect()"#,
        array(scalar),
    );
}

#[test]
fn qualified_calls_reject_an_incompatible_owner_or_argument_in_any_branch() {
    reject(r#"[[1],"s"].map(Array::len).collect()"#, "callback");
    reject(
        r#"let row=if true { [1] } else { ["u"] }; Array::push(&row, 1)"#,
        "expected type str",
    );
    reject(
        r#"let push=Array::push; [[1],["u"]].map(push,[1,2]).collect()"#,
        "callback",
    );
    reject(
        r#"class Box<T>{fn init(v:T){};fn get(v:T)->T:v}
[Box(1),Box("a")].map(Box::get,[1,2]).collect()"#,
        "callback",
    );
}

#[test]
fn qualified_interfaces_and_enum_functions_maintain_distinct_receivers() {
    result(
        r#"
interface Score<T> { fn score() -> T }
class Model {}
impl Score<int> for Model { fn score() -> int: 7 }
let score = Score::score
let model = Model()
let option = Option::Some(score(&model))
Option::unwrapOr(option, 0)
"#,
        Type::Int,
    );
    reject(
        "interface I { fn f() }; class A { fn f() {} }; I::f(A())",
        "receiver",
    );
    result("Option::Some(3).map(|x| x + 1).unwrapOr(0)", Type::Int);
    result("Result::Ok(3).unwrapOr(0)", Type::Int);
    result("Add::add(2,3)", Type::Int);
    result("Eq::eq(2,3)", Type::Bool);
    result("any::eq(3, 3)", Type::Bool);
    result(r#"let same = any::eq; same([1], "one")"#, Type::Bool);
    result(
        "Iterable::iter([1,2]).collect()",
        Type::Array(Box::new(Type::Int)),
    );
    result(
        "Iterable::iter((1,2)).collect()",
        Type::Array(Box::new(Type::Int)),
    );
    result(
        "Iterator::next(Iterable::iter(iter([1]))).unwrapOr(3)",
        Type::Int,
    );
    reject(
        "interface Add { fn add(other: int) -> int }; Add::add(1,2)",
        "receiver",
    );
}

#[test]
fn qualified_names_follow_value_aliases_and_lexical_shadowing() {
    result(
        "class A { fn get()->str:\"ok\" }; let Alias=A; Alias::get(A())",
        Type::Str,
    );
    result("fn str(x:int)->int:x; str::len(\"hello\")", Type::Int);
    reject(
        "class A {fn get()->int:1}; let a=A(); fn f(A:int)->int:A::get(a)",
        "expected a type",
    );
    reject(
        "fn f(Option:int)->int:Option::Some(1).unwrapOr(0)",
        "expected a type",
    );
}

#[test]
fn iterable_chains_project_callback_inputs_and_preserve_item_types() {
    result(
        r#"["abc","cd"].iter().map(str::len).collect()"#,
        Type::Array(Box::new(Type::Int)),
    );
    result(
        "[[1],[2]].map(Array::len).collect()",
        Type::Array(Box::new(Type::Int)),
    );
    reject("[1,2].iter().map(str::len).collect()", "callback");
    reject(r#"["a"].map(Array::len).collect()"#, "callback");
    result(
        r#"
class Row { fn score() -> int: 3 }
[Row()].iter().map(|row| row.score()).filter(|x| x > 0).collect()
"#,
        Type::Array(Box::new(Type::Int)),
    );
    result(
        r#"
[1, 2].map(function: |n| n + 3).filter(predicate: |n| n > 0).sum()
"#,
        Type::Int,
    );
    result(
        "[1].map(|x, y| x+y, [2], strict: true).collect()",
        Type::Array(Box::new(Type::Int)),
    );
    result("[1,2].enumerate().collect()[0][1]", Type::Int);
    result(
        "[1,2].sorted(reverse: true).reversed().collect()[0]",
        Type::Int,
    );
    reject("[1].map(|x| x.missing()).collect()", "missing");
    reject("[1].map(|x| x, strict: 2)", "bool");
    reject("[1].filter()", "argument");
}

#[test]
fn chain_resolution_prefers_real_fields_methods_and_lexical_bindings() {
    let externs = r#"extern c "fixture" { fn read(x:float)->int };"#;
    result(&format!("{externs} let ratio=3.0; ratio.read()"), Type::Int);
    reject(
        &format!("{externs} let n=1; n.read()"),
        "C argument requires exact type float",
    );
    result(
        r#"
fn label(input: any) -> int: 1
class Data { fn label() -> str: "yes" }
fn suffix(input: str, *, tail: str = "!") -> str: input + tail
fn identity<T>(value: T) -> T: value
let append = suffix
Data().label().append(tail: "?").identity()
"#,
        Type::Str,
    );
    result(
        "fn map(text: str, n: int) -> int: n; \"a\".map(1)",
        Type::Int,
    );
    reject(
        "fn n(value:any)->int:1; class C {let n = 3}; C().n()",
        "not callable",
    );
    reject(
        "fn length(value: str)->int:1; [1].length()",
        "expected type str",
    );
    reject(
        "fn bump(x:&int) {}; let x=1; x.bump()",
        "expected type &int",
    );
    result("fn bump(x:&int) {}; let x=1; (&x).bump()", Type::Unit);
    reject(
        "fn helper(x:int)->int:x; let n=1; let f=n.helper",
        "no member",
    );
}

#[test]
fn union_chains_require_the_same_dispatch_path_on_every_branch() {
    let mixed = r#"let a=if true { [1] } else { "u" };"#;
    result(
        &format!("{mixed} Iterable::iter(a).collect()"),
        Type::Array(Box::new(Type::Union(vec![Type::Int, Type::Str]))),
    );
    result(
        &format!("{mixed} Iterable::iter(a).map(str).collect()"),
        Type::Array(Box::new(Type::Str)),
    );
    result(
        &format!(r#"fn label(x:any)->str:"ok"; {mixed} a.label()"#),
        Type::Str,
    );
    result(
        r#"class A {fn label()->int:1}
class B {fn label()->str:"x"}
fn label(x:any)->bool:true
let x=if true {A()} else {B()}
x.label()"#,
        Type::Union(vec![Type::Int, Type::Str]),
    );
    for member in ["fn label()->int:1", "let label=3"] {
        reject(
            &format!(
                r#"class A {{ {member} }}
fn label(x:any)->str:"fallback"
let x=if true {{A()}} else {{"u"}}
x.label()"#
            ),
            "str has no member",
        );
    }
    reject(
        "fn len(x:any)->int:1; let a=if true { [1] } else { 1 }; a.len()",
        "int has no member",
    );
    reject(
        &format!("fn collect(x:str)->int:1; {mixed} Iterable::iter(a).collect()"),
        "expected type str",
    );
    reject(
        &format!("fn size(x:any)->int:1; fn run()->int {{let size=1; {mixed} a.size()}}"),
        "no member",
    );
}

#[test]
fn historical_spellings_are_scoped_to_bundled_owners_and_operator_protocols() {
    result(
        r#"let split = "a b".split; split(maxsplit: 1)[0]"#,
        Type::Str,
    );
    result(r#"str::split("a b", maxSplit: 1)[0]"#, Type::Str);
    reject(
        r#""a b".split(maxsplit: 1, maxSplit: 2)"#,
        "`maxSplit` supplied more than once",
    );
    reject(
        "fn split(maxSplit:int) {}; split(maxsplit:1)",
        "unknown named argument",
    );
    result(
        r#"
class User { fn is_empty() -> str: "user" }
class V {}
impl FloorDiv for V { fn floordiv(other: V) -> int: 1 }
let a = [1].to_sorted().is_empty()
let b = [1].toSorted().isEmpty()
let c = any_of([true]) && anyOf([true])
let d = V() // V()
let e = FloorDiv::floorDiv(V(), V())
User().is_empty()
"#,
        Type::Str,
    );
    reject(
        "class User { fn isEmpty()->bool:true }; User().is_empty()",
        "no member",
    );
}
