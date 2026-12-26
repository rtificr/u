//! Every path into a value parameter must isolate shared native children.
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use u_runtime::{Engine, Interpreter, Value, foreign::CallArgs};

const FILE: &str = "argument-boundaries.u";
const ENGINES: [Engine; 2] = [Engine::Interpreter, Engine::Auto];

fn run(engine: Engine, source: &str) -> (Interpreter, Value) {
    let ast = u_syntax::parse(FILE, source).unwrap_or_else(|e| panic!("{e}\n{source}"));
    let analysis = u_types::analyze(&ast, FILE, source, &[], &HashMap::new());
    assert!(
        analysis.errors.is_empty(),
        "{:?}\n{source}",
        analysis.errors
    );
    let mut vm = Interpreter::default();
    vm.set_engine(engine);
    vm.set_expression_types(HashMap::from([(FILE.into(), analysis.expr_types)]));
    vm.set_argument_types(HashMap::from([(FILE.into(), analysis.argument_types)]));
    vm.set_call_contracts(HashMap::from([(FILE.into(), analysis.call_contracts)]));
    let value = vm
        .run(&ast, FILE, source)
        .unwrap_or_else(|e| panic!("{engine:?}: {e}\n{source}"));
    (vm, value)
}

fn check(source: &str, expected: &str) {
    for engine in ENGINES {
        let (_vm, result) = run(engine, source);
        assert_eq!(result.to_string(), expected, "{engine:?}\n{source}");
    }
}

#[test]
fn decorator_factories_take_each_argument_before_the_next_one_runs() {
    check(
        r#"
let rows = [[1]]
fn bump() -> int {
    rows[0].push(2)
    3
}
fn observe(batch: [[int]], mark: int) -> fn(int) -> int {
    batch[0].push(mark)
    |n: int| n + batch[0][1]
}
@observe(rows.shallow_copy(), bump())
let score = 40
(rows, score)
"#,
        "([[1, 2]], 43)",
    );
}

#[test]
fn each_decorator_receives_its_own_value_even_after_another_returns_shared_rows() {
    check(
        r#"
let rows = [[1]]
fn grow(batch: [[int]]) -> [[int]] {
    batch[0].push(2)
    batch
}
fn select(input: [[int]]) -> [[int]] { rows.shallow_copy() }
@grow
let first = rows.shallow_copy()
@grow
@select
let second = [[5]]
(rows, first, second)
"#,
        "([[1]], [[1, 2]], [[1, 2]])",
    );
}

#[test]
fn overloaded_operators_copy_the_right_operand_and_keep_the_receiver() {
    check(
        r#"
let rows = [[1]]
class Model { let calls = 0 }
impl Add<[[int]], int> for Model {
    fn add(other: [[int]]) -> int {
        self.calls++
        other[0].push(3)
        sum(other[0])
    }
}
let model = Model()
let result = model + rows.shallow_copy()
(rows, model.calls, result)
"#,
        "([[1]], 1, 4)",
    );
}

#[test]
fn generators_bind_values_at_creation_and_keep_explicit_references_live() {
    check(
        r#"
fn* totals(batch: [[int]], shared: &[[int]]) -> Iterator<int> {
    batch[0].push(4)
    shared[0].push(5)
    yield sum(batch[0])
}
let rows = [[1]]
let cursor = totals(rows.shallow_copy(), &rows)
rows[0].push(2)
let first = next(cursor)
(rows, first)
"#,
        "([[1, 2, 5]], 5)",
    );
}

#[test]
fn host_calls_isolate_both_retained_arrays_and_shared_children_of_fresh_arrays() {
    for engine in ENGINES {
        let (mut vm, change) = run(
            engine,
            r#"
fn change(row: any, *, batch: any) -> ([int], [int]) {
    row.push(2)
    batch[0].push(3)
    (row, batch[0])
}
change
"#,
        );
        // The host keeps this row and passes it twice. The named argument
        // owns its outer allocation, so checking only that Rc would miss it.
        let row = Value::Array(Rc::new(RefCell::new(vec![Value::Int(1)])));
        let arguments = || {
            let mut args = CallArgs::positional([row.clone()]);
            let batch = Value::Array(Rc::new(RefCell::new(vec![row.clone()])));
            args.named.insert("batch".into(), batch);
            args
        };
        let direct = vm.call_value(change.clone(), arguments()).unwrap();
        assert_eq!(direct.to_string(), "([1, 2], [1, 3])", "{engine:?}");
        assert_eq!(row.to_string(), "[1]", "{engine:?}");
        let callback = vm
            .callback_context()
            .call_value(change, arguments())
            .unwrap();
        assert_eq!(callback.to_string(), "([1, 2], [1, 3])", "{engine:?}");
        assert_eq!(row.to_string(), "[1]", "{engine:?}");
    }
}
