//! Both engines use the same checked metadata and atomic publication rules.
use std::{any::Any, collections::HashMap, rc::Rc};
use u_runtime::{
    CallbackContext, Engine, Interpreter, Value,
    foreign::{CallArgs, ForeignValue},
};

fn checked(text: &str) {
    let file = "assign.u";
    let ast = u_syntax::parse(file, text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let analysis = u_types::analyze(&ast, file, text, &[], &HashMap::new());
    assert!(analysis.errors.is_empty(), "{:?}\n{text}", analysis.errors);
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_expression_types(HashMap::from([(file.into(), analysis.expr_types.clone())]));
        vm.set_argument_types(HashMap::from([(
            file.into(),
            analysis.argument_types.clone(),
        )]));
        vm.set_call_contracts(HashMap::from([(
            file.into(),
            analysis.call_contracts.clone(),
        )]));
        vm.run(&ast, file, text)
            .unwrap_or_else(|error| panic!("{engine:?}: {error}\n{text}"));
    }
}

#[test]
fn swaps_reuse_lexical_cells_and_scope_shadowing_and_yield_unit() {
    checked(
        r#"
let left, right = 1, 2
let p = &left
let read = || left
if true {
    let left = 7
    left, right = right, left
    assert(left == 2 && right == 7)
}
let status = if true { (left, right) = right, left } else { () }
assert(status == () && *p == 7 && read() == 7 && right == 1)

fn pair<T>(a: T, b: T) -> (T, T) { a, b = b, a; return a, b }
let packed = left, right
packed = pair(left, right)
left, right = packed
assert(*p == 1 && right == 7)
let _ = 9
let mid, last = [0], 0
(_, ...mid, last), _ = (0, 10, 20, 30), 6
assert(_ == 9 && mid == [10, 20] && last == 30)
"#,
    );
}

#[test]
fn collection_copies_and_object_and_reference_identity_survive_swaps() {
    checked(
        r#"
let a, b = [1], [2]
let cell = &a
let old = &a[0]
let append = a.append
a, b = b, a
*old = 9
append(4)
assert(a == [2] && b == [1] && *cell == [2] && *old == 9)

class Item { let data = 1 }
let first, second = Item(), Item()
let alias = first
first, second = second, first
alias.data = 9
assert(second.data == 9 && first.data == 1)
let left, right = &a, &b
left, right = right, left
left.append(3)
assert(b == [1, 3])
"#,
    );
}

#[test]
fn projections_pull_and_evaluate_once_before_converting_float_slots() {
    checked(
        r#"
let head = 0.0
let rest: [float] = []
let foot = 0
let seen: [int] = []
fn emit(i: int) -> int {
    seen.append(i)
    assert(head == 0 && foot == 0 && rest == [])
    i
}
head, ...rest, foot = (emit(i) for i in range(1, 6))
assert(seen == [1, 2, 3, 4, 5])
assert(head / 2 == 0.5 && rest == [2, 3, 4] && rest[1] / 2 == 1.5 && foot == 5)
head, ...rest, foot = (7, 9)
assert(rest == [] && head == 7 && foot == 9)
let name = ""
(name, foot), ..._ = {"alpha": 10, "beta": 20}
assert(name == "alpha" && foot == 10)
let order: [int] = []
fn mark(i: int) -> int { order.append(i); i }
head, foot = mark(5), mark(6)
assert(order == [5, 6] && head == 5 && foot == 6)
"#,
    );
}

#[test]
fn failed_shapes_conversions_and_iterators_preserve_only_independent_effects() {
    checked(
        r#"
let a, b, c = 1, 2, 3
let p = &a
let cursor = range(8)
assert(try { a, (b, c) = 9, cursor; false } except as err { err.contains("too many values") })
assert(cursor.next() == Some(3) && (a, b, c) == (1, 2, 3))
let short = range(1)
assert(try { a, (b, c) = 9, short; false } except as err { err.contains("expected 2 values") })
assert(short.next() == None && (a, b, c) == (1, 2, 3))

let calls = 0
fn produce() -> any {
    calls++
    a = 77
    return 4, (5, "bad")
}
assert(try { a, (b, c) = produce(); false } except as err { err == "expected int, found str" })
assert(calls == 1 && *p == 77 && b == 2 && c == 3)
let batch = [0]
let incoming: any = (4, 5, "bad", 6)
assert(try { a, ...batch, c = incoming; false } except as err { err == "expected int, found str" })
assert(batch == [0] && a == 77 && c == 3)

fn fail(i: int) -> int {
    if i == 2 { raise "stopped" }
    b += 1
    i
}
assert(try { a, ..._, c = (fail(i) for i in range(4)); false } except as err { err == "stopped" })
assert((a, b, c) == (77, 4, 3))
"#,
    );
}

#[test]
fn callbacks_keep_their_context_and_keyword_arguments() {
    checked(
        r#"
let f: fn(int) -> int = |x| x
let callbacks: [fn(int) -> int] = []
let n = 0
f, n = |x| x * 2, 6
assert(f(n) == 12)
n, ...callbacks = 2, |x| x + 3, |x| x * 5
assert(callbacks[0](n) == 5 && callbacks[1](n) == 10)
let g = |v: int| v + 1
let h = |v: int| v + 2
g, h = h, g
assert(g(v: 1) == 3 && h(v: 1) == 2)
"#,
    );
}

#[test]
fn contract_tightening_during_evaluation_applies_to_the_original_storage() {
    checked(
        r#"
let values: any = []
let previous = values.append
let after = 0
fn narrow() -> any {
    let guard: &[int] = &values
    "bad"
}
assert(try { values, after = ["new"], narrow(); false } except as e { e == "expected int, found str" })
assert(values == [] && after == 0)
assert(try { previous("bad"); false } except as e { e == "expected int, found str" })
values, after = ["ok"], 7
assert(values == ["ok"] && after == 7)
assert(try { previous("bad"); false } except as e { e == "expected int, found str" })
"#,
    );
}

fn unchecked(vm: &mut Interpreter, text: &str) -> Value {
    let ast = u_syntax::parse("entry.u", text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    vm.run(&ast, "entry.u", text)
        .unwrap_or_else(|e| panic!("{e}\n{text}"))
}

#[test]
fn unchecked_embeddings_validate_every_target_including_import_aliases() {
    let source = "pub let n = 4";
    let mut vm = Interpreter::default();
    vm.set_module_paths(HashMap::from([(
        ("entry.u".into(), vec!["origin".into()]),
        "origin.u".into(),
    )]));
    vm.set_module_sources(HashMap::from([(
        "origin.u".into(),
        (source.into(), u_syntax::parse("origin.u", source).unwrap()),
    )]));
    unchecked(
        &mut vm,
        r#"
use origin.n as first
use origin.n as second
let x = 1
const y = 2
assert(try { x, y = 9, 8; false } except as e { e.contains("constant") })
assert(try { x, missing = 9, 8; false } except as e { e.contains("unknown variable") })
assert(try { x, first, second = 9, 8, 7; false } except as e { e.contains("duplicate") })
let missing = 3
assert((x, y, missing, first, second) == (1, 2, 3, 4, 4))
x, first = first, x
assert((x, first, second) == (4, 1, 1))
"#,
    );
}

// A getter re-enters U while a reference is checked. A finalizer runs
// when a replaced value loses its last owner.
#[derive(Default)]
struct Probe {
    callback: Option<(CallbackContext, Value)>,
    on_drop: bool,
}

impl Probe {
    fn notify(&self) -> Result<Value, String> {
        let (context, callback) = self.callback.as_ref().unwrap();
        context.call_value(callback.clone(), CallArgs::default())
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if self.on_drop {
            let _ = self.notify();
        }
    }
}

impl ForeignValue for Probe {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        "probe".into()
    }
    fn get_member(&self, name: &str) -> Result<Value, String> {
        self.notify()?;
        Ok(if name == "good" {
            Value::Int(5)
        } else {
            Value::Unit
        })
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        unreachable!()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        unreachable!()
    }
    fn call_with_context(
        &self,
        args: CallArgs,
        context: &CallbackContext,
    ) -> Result<Value, String> {
        Ok(Value::Foreign(Rc::new(Probe {
            callback: Some((context.clone(), args.positional[0].clone())),
            on_drop: matches!(args.positional[1], Value::Bool(true)),
        })))
    }
}

#[test]
fn host_checks_observe_the_old_bindings_and_finalizers_observe_the_complete_update() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_foreign_module_loader(|_| Ok(Value::Foreign(Rc::new(Probe::default()))));
        unchecked(
            &mut vm,
            r#"
use probe
let events = []
let a: int = 1
let n = 4
let link: &int = &n
let getter = probe(|| { events.append(a); a = 77 }, false)
assert(try { a, link = 9, &getter.bad; false } except as e { e.contains("expected int") })
assert(events == [1] && a == 77 && *link == 4)
a, link = 9, &getter.good
assert(events == [1, 77] && a == 9)

let x: any = 0
let y: any = 1
x = probe(|| events.append((x, y)), true)
x, y = 3, 4
assert(events == [1, 77, (3, 4)])
"#,
        );
    }
}
