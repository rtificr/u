#[path = "adapters/generators.rs"]
mod generators;
#[path = "adapters/streams.rs"]
mod streams;

use std::{collections::HashMap, rc::Rc};
use u_runtime::{Engine, Interpreter, Value, foreign::CallArgs};

fn run(vm: &mut Interpreter, source: &str) -> Result<String, String> {
    let ast = u_syntax::parse("adapters.u", source).map_err(|e| e.message)?;
    vm.run(&ast, "adapters.u", source)
        .map(|v| v.to_string())
        .map_err(|e| e.message)
}

fn check(source: &str) {
    let file = "adapters.u";
    let ast = u_syntax::parse(file, source).unwrap();
    let info = u_types::analyze(&ast, file, source, &[], &HashMap::new());
    assert!(info.errors.is_empty(), "{:?}", info.errors);
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_expression_types(HashMap::from([(file.into(), info.expr_types.clone())]));
        vm.set_argument_types(HashMap::from([(file.into(), info.argument_types.clone())]));
        vm.set_call_contracts(HashMap::from([(file.into(), info.call_contracts.clone())]));
        vm.run(&ast, file, source)
            .unwrap_or_else(|err| panic!("{engine:?}: {err}"));
    }
}

#[test]
fn dynamic_views_preserve_typed_cursor_identity_checks_and_references() {
    check(
        r#"
fn erase(input:Iterator<any>)->Iterator<any>: iter(input)
let raw:any = iter([1,2,"bad",4,5])
let xs:Iterator<int> = raw
let alias = xs
for i in range(100) { xs = erase(iter(xs)) }
assert(xs == alias && xs == iter(xs))
assert(raw.next() == Some(1) && xs.next() == Some(2))
let error = try { erase(xs).next(); "" } except as e { e }
assert(error == "expected int, found str")
assert(raw.next() == Some(4) && xs.next() == Some(5))
assert(xs.next() == None)
xs = iter(xs)
assert(xs == alias && xs.next() == None)
let floats:Iterator<float> = range(1, 3)
let half = match erase(floats).next() { Some(n): n/2 None: 0.0 }
assert(half == 0.5)
let x = 1
let refs:Iterator<&int> = iter([&x])
for p in iter(refs) { *p = 4 }
assert(x == 4)
"#,
    );
}

#[test]
fn iter_retries_errors_but_never_reopens_a_finished_custom_source() {
    check(
        r#"
class Rows { let n=0 }
impl Iterator<int> for Rows {
    fn next()->Option<int> {
        self.n++
        if self.n==1 { raise "retry" }
        if self.n==3: None else: Some(self.n)
    }
}
let source = Rows()
let cursor = iter(source)
let error = try { cursor.next(); "" } except as e { e }
assert(error == "retry" && cursor.next() == Some(2))
assert(cursor.next() == None && cursor.next() == None)
assert(source.n == 3 && source.next() == Some(4))
"#,
    );
}

#[test]
fn active_view_can_cross_a_type_boundary_but_cannot_pull_recursively() {
    check(
        r#"
let on_pull:any = || ()
class Source { let n=0 }
impl Iterator<int> for Source {
    fn next()->Option<int> { on_pull(); Some(self.n++) }
}
let cursor:Iterator<int> = Source()
let alias = cursor
on_pull = || { cursor = iter(cursor) }
for i in range(100) { assert(cursor.next() == Some(i)) }
assert(cursor == alias)
on_pull = || cursor.next()
let error = try { cursor.next(); "" } except as e { e }
assert(error == "iterator is already advancing")
on_pull = || ()
assert(alias.next() == Some(100))
"#,
    );
}

#[test]
fn typed_view_keeps_its_source_live_only_until_exhaustion() {
    let mut vm = Interpreter::default();
    let source = "fn typed(xs:any)->Iterator<int>:xs\n(typed,range(1))";
    let ast = u_syntax::parse("adapters.u", source).unwrap();
    let Value::Tuple(mut pair) = vm.run(&ast, "adapters.u", source).unwrap() else {
        panic!("expected function and source");
    };
    let input = pair.pop().unwrap();
    let Value::Iterator(cursor) = &input else {
        panic!("expected source iterator");
    };
    let observed = Rc::downgrade(cursor);
    let view = vm
        .call_value(pair.pop().unwrap(), CallArgs::positional([input]))
        .unwrap();
    vm.collect_garbage();
    assert!(observed.upgrade().is_some());
    let context = vm.callback_context();
    assert!(matches!(context.advance(&view), Ok(Some(Value::Int(0)))));
    assert!(context.advance(&view).unwrap().is_none());
    vm.collect_garbage();
    assert!(observed.upgrade().is_none());
    assert!(context.advance(&view).unwrap().is_none());
}

#[test]
fn zip_and_enumerate_are_lazy_fused_and_share_cursors() {
    let mut vm = Interpreter::default();
    let src = r#"
let huge=range(1,9223372036854775807)
let rows=enumerate(zip(huge,["a","b"]),start:4)
let part=rows.next()
let remaining=[(i,x,y) for (i,(x,y)) in rows]
let done=rows.next()
(part, remaining, done, huge.next())
"#;
    let ast = u_syntax::parse("adapters.u", src).unwrap();
    u_types::check(&ast, "adapters.u", src).unwrap();
    assert_eq!(
        run(&mut vm, src).unwrap(),
        "(Some((4, (1, a))), [(5, 2, b)], None, Some(4))"
    );
    assert_eq!(
        run(
            &mut vm,
            "let cursor=iter([1,2,3,4]); [p for p in zip(cursor,cursor)]"
        )
        .unwrap(),
        "[(1, 2), (3, 4)]"
    );
    assert_eq!(run(&mut vm,r#"let words = ["oak", "elm"]; let it=iter(words); words.clear(); (it.next(),it.next(),it.next())"#).unwrap(),"(Some(oak), Some(elm), None)");
}

#[test]
fn invalid_adapters_report_a_normal_runtime_error_even_without_prechecking() {
    for (src, part) in [
        ("enumerate([1,2],start:true)", "int"),
        ("enumerate([1], 1, start:2)", "duplicate"),
        ("enumerate()", "iterable"),
        ("iter(1)", "iterable"),
        ("zip([], 9)", "iterable"),
        ("zip([], strict:1)", "expected bool"),
        ("zip(left:[], right:[])", "unknown named"),
        (
            "let it=enumerate([1,2],9223372036854775807); it.next(); it.next()",
            "overflow",
        ),
    ] {
        let message = run(&mut Interpreter::default(), src).unwrap_err();
        assert!(message.contains(part), "{src}: {message}");
    }
    let mut vm = Interpreter::default();
    assert_eq!(
        run(
            &mut vm,
            "let it=enumerate([1],9223372036854775807); it.next(); it.next()"
        )
        .unwrap(),
        "None"
    );
}

#[test]
fn reentry_never_borrows_the_same_cursor_across_a_callback() {
    let mut vm = Interpreter::default();
    let src = r#"
let callback:any=|| ()
class Source {}
impl Iterator<int> for Source {
    fn next()->Option<int> {callback(); Some(4)}
}
let cursor=enumerate(Source())
callback=|| cursor.next()
cursor.next()
"#;
    assert!(run(&mut vm, src).unwrap_err().contains("already advancing"));
    assert_eq!(
        run(&mut vm, "callback=|| (); cursor.next()").unwrap(),
        "Some((0, 4))"
    );
}

#[test]
fn run_module_isolated_exports_are_live_even_after_cleanup() {
    let src = "let hidden=10\npub let position=0\npub fn bump(step:int)->int {position+=step;position+hidden}";
    let ast = u_syntax::parse("module.u", src).unwrap();
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let a = vm.run_module(&ast, "module.u", src).unwrap();
        let b = vm.run_module(&ast, "module.u", src).unwrap();
        vm.collect_garbage();
        assert_eq!(
            a.borrow().list_exports().collect::<Vec<_>>(),
            ["position", "bump"]
        );
        assert!(a.borrow().export_value("hidden").is_none());
        let increment = a.borrow().export_value("bump").unwrap();
        assert_eq!(
            vm.call_value(increment, CallArgs::positional(vec![Value::Int(3)]))
                .unwrap()
                .to_string(),
            "13"
        );
        assert_eq!(
            a.borrow().export_value("position").unwrap().to_string(),
            "3"
        );
        assert_eq!(
            b.borrow().export_value("position").unwrap().to_string(),
            "0"
        );
        assert!(run(&mut vm, "position").is_err());
    }
}
