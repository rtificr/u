//! Interpreter invariants for owned iterator inputs and lexical rows.
use indexmap::IndexMap;
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use u_runtime::{Builtin, Engine, Interpreter, Key, RuntimeError, Value, foreign::CallArgs};

const FILE: &str = "iteration.u";

fn execute(vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
    let ast = u_syntax::parse(FILE, text).unwrap_or_else(|error| panic!("{error}\n{text}"));
    vm.run(&ast, FILE, text)
}

fn check(text: &str, expected: &str) {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let value = execute(&mut vm, text).unwrap_or_else(|error| panic!("{error}\n{text}"));
        assert_eq!(value.to_string(), expected, "{engine:?}\n{text}");
    }
}

fn iter(vm: &mut Interpreter, input: Value) -> Value {
    vm.call_value(
        Value::Builtin(Builtin::Iter),
        CallArgs::positional(vec![input]),
    )
    .unwrap()
}

#[test]
fn host_owned_containers_still_snapshot_every_aliased_child() {
    let mut vm = Interpreter::default();
    let context = vm.callback_context();
    let shared = Rc::new(RefCell::new(vec![Value::Int(42)]));
    let child = || Value::Array(shared.clone());
    let tuple = Value::Tuple(vec![child(), child()]);
    let tag = Value::Tag("Row".into(), vec![child()], None, None);
    let dict = Value::Dict(Rc::new(RefCell::new(IndexMap::from([(
        Key::S("feature".into()),
        child(),
    )]))));
    let input = Value::Array(Rc::new(RefCell::new(vec![tuple, tag, dict])));
    let cursor = iter(&mut vm, input);
    shared.borrow_mut().clear();
    let Value::Tuple(pair) = context.advance(&cursor).unwrap().unwrap() else {
        panic!()
    };
    let Value::Array(left) = &pair[0] else {
        panic!()
    };
    left.borrow_mut().clear();
    assert_eq!(pair[1].to_string(), "[42]");
    assert_eq!(
        context.advance(&cursor).unwrap().unwrap().to_string(),
        "Row([42])"
    );
    assert_eq!(
        context.advance(&cursor).unwrap().unwrap().to_string(),
        r#"{"feature": [42]}"#
    );
    assert!(context.advance(&cursor).unwrap().is_none());

    shared.borrow_mut().push(Value::Int(7));
    let table = Value::Dict(Rc::new(RefCell::new(IndexMap::from([(
        Key::I(1),
        child(),
    )]))));
    let pairs = iter(&mut vm, table);
    let rows = iter(&mut vm, Value::Tuple(vec![child()]));
    shared.borrow_mut().clear();
    assert_eq!(
        context.advance(&pairs).unwrap().unwrap().to_string(),
        "(1, [7])"
    );
    assert_eq!(context.advance(&rows).unwrap().unwrap().to_string(), "[7]");
}

#[test]
fn weak_observers_of_temporary_children_do_not_follow_the_snapshot() {
    let mut vm = Interpreter::default();
    let child = Rc::new(RefCell::new(vec![Value::Int(7)]));
    let observed = Rc::downgrade(&child);
    let cursor = iter(&mut vm, Value::Tuple(vec![Value::Array(child)]));
    assert!(observed.upgrade().is_none());
    let next = vm.callback_context().advance(&cursor).unwrap().unwrap();
    assert_eq!(next.to_string(), "[7]");
}

#[test]
fn escaped_cells_and_references_survive_later_rows_and_collection() {
    let mut vm = Interpreter::default();
    execute(
        &mut vm,
        r#"
let i = 99
let readers = []
let links = []
for (i, x) in enumerate(range(5000)) {
    if i%1000 == 1 {
        readers.push(|| i+x)
        links.push(&x)
        continue
    }
    if i%7 == 0 { let i = -100; assert(i == -100) }
}
"#,
    )
    .unwrap();
    vm.collect_garbage();
    let text = r#"
let p=links[1]
*p=200
(i,readers[0](),readers[1](),readers[4](),*links[2])
"#;
    assert_eq!(
        execute(&mut vm, text).unwrap().to_string(),
        "(99, 2, 1201, 8002, 2001)"
    );
}

#[test]
fn rejected_filters_can_capture_a_row_and_nested_parents_stay_distinct() {
    check(
        r#"
let saved = []
fn keep(f:any)->bool { saved.push(f); false }
let empty = [x for x in range(5) if x%2==0 if keep(|| x)]
let rows = [x*10+y for x in range(4) if x>0 for y in range(x) if y%2==0]
let streams = [(x+y for y in range(2)) for x in range(4)]
let labels = {i:i+1 for i in range(4) if i>1}
(empty, saved[0](), saved[1](), saved[2](), rows, collect(streams[1]), collect(streams[3]), labels[3])
"#,
        "([], 0, 2, 4, [10, 20, 30, 32], [1, 2], [3, 4], 4)",
    );
}

#[test]
fn unchecked_binding_hints_follow_each_input() {
    check(
        r#"
let data = []
for x in [1.5, 1, 1.5, 1] { x=3; data.push(x/2) }
let pairs = []
for (x,y) in [(1,1.5),(1.5,1),(1,1)] { x=3; y=3; pairs.push((x/2,y/2)) }
(data,pairs)
"#,
        "([1.5, 1, 1.5, 1], [(1, 1.5), (1.5, 1), (1, 1)])",
    );
}

#[test]
fn checked_reused_slots_still_reject_bad_writes_and_preserve_source_order() {
    let text = r#"
let bad:any = false
let log = []
for (i,x) in enumerate(range(10)) {
    log.push(i)
    if i==4 { x=bad }
}
"#;
    let ast = u_syntax::parse(FILE, text).unwrap();
    let checked = u_types::analyze(&ast, FILE, text, &[], &HashMap::new());
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
    let mut vm = Interpreter::default();
    vm.set_expression_types(HashMap::from([(FILE.into(), checked.expr_types)]));
    let error = vm.run(&ast, FILE, text).unwrap_err();
    assert_eq!(error.message, "expected int, found bool");
    assert!(error.span.offset() >= text.find("x=bad").unwrap());
    assert_eq!(
        execute(&mut vm, "log").unwrap().to_string(),
        "[0, 1, 2, 3, 4]"
    );
}

#[test]
fn later_unpack_failures_advance_the_source_once_and_stop() {
    let mut vm = Interpreter::default();
    let error = execute(
        &mut vm,
        r#"
let input = iter([[1,2],[3,4],[5],[6,7]])
let log = []
for (x,y) in input { log.push(x+y) }
"#,
    )
    .unwrap_err();
    assert_eq!(error.message, "expected 2 values to unpack, found 1");
    assert_eq!(
        execute(&mut vm, "(log,input.next())").unwrap().to_string(),
        "([3, 7], Some([6, 7]))"
    );
}

struct Hook(Box<dyn Fn() -> Result<Value, String>>);

impl u_runtime::foreign::ForeignValue for Hook {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        Err("no members".into())
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        Err("read only".into())
    }
    fn display(&self) -> String {
        "hook".into()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        (self.0)()
    }
    fn next(&self) -> Result<Option<Value>, String> {
        match (self.0)()? {
            Value::Unit => Ok(None),
            item => Ok(Some(item)),
        }
    }
}

#[test]
fn callbacks_can_replace_inferred_types_between_pulls() {
    let vm = Rc::new(RefCell::new(Interpreter::default()));
    let source = r#"
let log = []
fn consume(reset:any) {
    for x in range(6) {
        log.push(x)
        if x==2 { reset() }
    }
}
consume
"#;
    let start = source.find("x in range").unwrap();
    let context = vm.borrow().callback_context();
    let consume = execute(&mut vm.borrow_mut(), source).unwrap();
    let handle = vm.clone();
    let replace = Value::Foreign(Rc::new(Hook(Box::new(move || {
        handle.borrow_mut().set_expression_types(HashMap::from([(
            FILE.into(),
            vec![(start..start + 1, u_types::Type::Bool)],
        )]));
        Ok(Value::Unit)
    }))));
    let error = context
        .call_value(consume, CallArgs::positional(vec![replace]))
        .unwrap_err();
    assert!(error.contains("expected bool, found int"), "{error}");
    assert_eq!(
        execute(&mut vm.borrow_mut(), "log").unwrap().to_string(),
        "[0, 1, 2]"
    );
}

#[test]
fn foreign_pull_observes_dropped_rows_and_can_invoke_u() {
    let mut vm = Interpreter::default();
    let tick = execute(
        &mut vm,
        "let calls=0; fn tick()->int { calls+=1; calls }; tick",
    )
    .unwrap();
    let context = vm.callback_context();
    let previous = RefCell::new(std::rc::Weak::new());
    let pull = Value::Foreign(Rc::new(Hook(Box::new(move || {
        assert!(
            previous.borrow().upgrade().is_none(),
            "row retained across pull"
        );
        let value = context.call_value(tick.clone(), CallArgs::default())?;
        if matches!(value, Value::Int(5)) {
            return Ok(Value::Unit);
        }
        let row = Rc::new(RefCell::new(vec![value]));
        previous.replace(Rc::downgrade(&row));
        Ok(Value::Array(row))
    }))));
    let cursor = Value::Iterator(Rc::new(RefCell::new(u_runtime::NativeIterator::Enumerate(
        Box::new(pull),
        Some(0),
    ))));
    let consume = execute(
        &mut vm,
        "fn read(it:any)->[int]: [row[0] for (i,row) in it if i!=1]; read",
    )
    .unwrap();
    let output = vm
        .call_value(consume, CallArgs::positional(vec![cursor]))
        .unwrap();
    assert_eq!(output.to_string(), "[1, 3, 4]");
    assert_eq!(execute(&mut vm, "calls").unwrap().to_string(), "5");
}

#[test]
fn suspended_generators_do_not_hide_edges_from_cycle_collection() {
    let mut vm = Interpreter::default();
    let generator = execute(
        &mut vm,
        r#"
fn make() -> any {
    let stream:any = ()
    stream = (i for i in range(100) if i%2==0)
    stream
}
make()
"#,
    )
    .unwrap();
    let Value::Iterator(cursor) = &generator else {
        panic!()
    };
    let observed = Rc::downgrade(cursor);
    let context = vm.callback_context();
    for expected in [0, 2, 4] {
        let item = context.advance(&generator).unwrap().unwrap();
        assert!(matches!(item, Value::Int(i) if i == expected));
        vm.collect_garbage();
    }
    drop(generator);
    vm.collect_garbage();
    assert!(observed.upgrade().is_none());
}

#[test]
fn generator_yields_keep_refs_and_outer_pattern_bindings_distinct() {
    check(
        r#"
let data = (x*10+y for x in range(4) if x>0 for y in range(x))
let pointers = collect((&x for x in range(6) if x%2==0))
let middle = pointers[1]
*middle = 300
(collect(data), *pointers[0], *pointers[1], *pointers[2])
"#,
        "([10, 20, 21, 30, 31, 32], 0, 300, 4)",
    );
}

#[test]
fn collect_detaches_aliased_rows_even_when_the_outer_input_is_owned() {
    let shared = Rc::new(RefCell::new(vec![Value::Int(8)]));
    let child = Value::Array(shared.clone());
    let mut vm = Interpreter::default();
    for source in [
        Value::Array(Rc::new(RefCell::new(vec![child.clone()]))),
        Value::Tuple(vec![child.clone()]),
    ] {
        let rows = vm
            .call_value(
                Value::Builtin(Builtin::Collect),
                CallArgs::positional(vec![source]),
            )
            .unwrap();
        shared.borrow_mut()[0] = Value::Int(99);
        assert_eq!(rows.to_string(), "[[8]]");
        shared.borrow_mut()[0] = Value::Int(8);
    }
}

#[test]
fn repeated_numeric_operations_keep_primitive_contract_errors_and_spans() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        for _ in 0..2 {
            for (expression, message) in [
                (
                    "true + false",
                    "missing `Add.add` implementation for `bool`",
                ),
                ("1 @ 2", "missing `MatMul.matmul` implementation for `int`"),
                (
                    "1 @ 2.0",
                    "missing `MatMul.matmul` implementation for `float`",
                ),
                ("9223372036854775807 + 1", "integer overflow"),
            ] {
                // Warm the same process-wide cache with other operand types.
                let text = format!("1 + 2; 1.0 + 2; true == false; {expression}");
                let error = execute(&mut vm, &text).unwrap_err();
                assert_eq!(error.message, message, "{engine:?} {expression}");
                assert_eq!(error.span.offset(), text.len() - expression.len());
                assert_eq!(error.span.len(), expression.len());
            }
        }
    }
}
