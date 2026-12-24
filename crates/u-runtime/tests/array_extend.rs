//! Collection methods consume the same sources as loops. A failing stream
//! must never append a prefix, even through a retained method or a host.
use std::{any::Any, cell::RefCell, collections::HashMap, rc::Rc};
use u_runtime::{
    Engine, Interpreter, Value,
    foreign::{CallArgs, ForeignValue},
};

fn checked(text: &str) {
    let file = "extend.u";
    let program = u_syntax::parse(file, text).unwrap_or_else(|error| panic!("{text}\n{error}"));
    let analysis = u_types::analyze(&program, file, text, &[], &HashMap::new());
    assert!(analysis.errors.is_empty(), "{text}\n{:?}", analysis.errors);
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
        vm.run(&program, file, text)
            .unwrap_or_else(|error| panic!("{text}\n{error}"));
    }
}

#[test]
fn native_sequences_generators_and_aliases_keep_the_receivers_contract() {
    checked(
        r#"
let xs: [float] = [1.0]
let first = &xs[0]
let extend = xs.extend
let pair: fn((int, int)) -> () = extend
pair((2, 3))
extend(...(range(4, 6),))
xs.extend(n * 2 for n in range(3, 5))
let more: fn(Iterator<int>) -> () = xs.extend
more(range(9, 10))
assert(xs == [1, 2, 3, 4, 5, 6, 8, 9])
assert(xs[2] / 2 == 1.5 && xs[-1] / 2 == 4.5)
*first = 10
assert(xs[0] == 10)
let size = xs.len
xs = []
extend((11, 12))
assert(size() == 10 && xs == [])

let chars: [str] = []
chars.extend("aβ🦀")
assert(chars == ["a", "β", "🦀"])
let pairs: [(str, int)] = []
pairs.extend({"a": 1, "b": 2})
assert(pairs == [("a", 1), ("b", 2)])
let rows = [[1]]
rows.extend(rows)
rows.extend(row for row in rows)
rows[0].append(2)
assert(rows == [[1, 2], [1], [1], [1]])
"#,
    );
}

#[test]
fn user_iterables_mutation_and_empty_or_failing_sources_are_staged() {
    checked(
        r#"
class Dataset {}
impl Iterable<int> for Dataset {
    fn iter() -> Iterator<int>: range(1, 3)
}
class Steps { let i = 3 }
impl Iterator<int> for Steps {
    fn next() -> Option<int> { if self.i < 5 { Some(self.i++) } else { None } }
}
let xs: [int] = []
xs.extend(Dataset())
let steps = Steps()
xs.extend(steps)
xs.extend(steps)
assert(xs == [1, 2, 3, 4])

fn produce(i: int) -> int { xs.append(i + 10); i }
xs.extend(produce(i) for i in range(2))
assert(xs == [1, 2, 3, 4, 10, 11, 0, 1])
xs.clear()
fn risky(i: int) -> int {
    xs.append(i + 10)
    if i == 1 { raise "stopped" }
    i
}
assert(try { xs.extend(risky(i) for i in range(3)); false } except as e { e == "stopped" })
assert(xs == [10, 11])
let incoming: any = iter([1, "bad", 3])
let append_all = xs.extend
assert(try { append_all(incoming); false } except as e { e == "expected int, found str" })
assert(xs == [10, 11] && incoming.next() == Some(3))
"#,
    );
}

#[test]
fn source_callbacks_can_strengthen_the_target_contract_while_items_are_pending() {
    for write in ["xs.extend(source)", "xs[:] = source"] {
        for end in [1, 2] {
            // Narrow either before yielding a second value or while exhausting
            // the source. A previously staged string cannot enter [int].
            let text = format!(
                r#"
let xs: any = []
fn keep(i: int) -> bool {{
    if i == 1 {{ let guarded: &[int] = &xs }}
    i < {end}
}}
let source = ("bad" for i in range(2) if keep(i))
assert(try {{ {write}; false }} except as e {{ e == "expected int, found str" }})
assert(xs == [])
"#
            );
            checked(&text);
        }
    }
}

#[test]
fn reject_bad_elements_noniterables_labels_and_incompatible_function_projections() {
    for bad in [
        "xs.extend(1)",
        "xs.extend(\"abc\")",
        "xs.extend((1, \"bad\"))",
        "xs.extend({1: 2})",
        "xs.extend(false for i in range(2))",
        "xs.extend()",
        "xs.extend(range(2), range(3))",
        "xs.extend(items: [1])",
        "let f = xs.extend; f((1.5,))",
        "let f: fn(Iterator<str>) -> () = xs.extend",
        "let f: fn(int) -> () = xs.extend",
        "fn nominal(x: Iterable<int>) {}; nominal([1])",
        "let words = \"\".join; words(range(3))",
    ] {
        let text = format!("let xs: [int] = []\n{bad}");
        let p = u_syntax::parse("reject.u", &text).unwrap();
        assert!(u_types::check(&p, "reject.u", &text).is_err(), "{bad}");
    }
}

#[derive(Clone)]
struct Rows {
    row: Rc<RefCell<Vec<Value>>>,
    fail: bool,
}

impl ForeignValue for Rows {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        "rows".into()
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        unreachable!()
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        unreachable!()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        unreachable!()
    }
    fn iter(&self) -> Result<Rc<dyn ForeignValue>, String> {
        Ok(Rc::new(self.clone()))
    }
    fn next(&self) -> Result<Option<Value>, String> {
        let mut row = self.row.borrow_mut();
        let Value::Int(n) = &mut row[0] else {
            unreachable!()
        };
        if *n == 2 {
            return if self.fail {
                Err("row failure".into())
            } else {
                Ok(None)
            };
        }
        *n += 1;
        Ok(Some(Value::Array(self.row.clone())))
    }
}

#[test]
fn host_rows_are_snapshotted_per_pull_and_host_errors_do_not_commit_a_prefix() {
    let mut vm = Interpreter::default();
    let eval = |vm: &mut Interpreter, source: &str| {
        let p = u_syntax::parse("host.u", source).unwrap();
        vm.run(&p, "host.u", source).unwrap()
    };
    let extend = eval(&mut vm, "let rows: [any] = []\nrows.extend");
    for fail in [false, true] {
        let source = Rows {
            row: Rc::new(RefCell::new(vec![Value::Int(0)])),
            fail,
        };
        let args = CallArgs::positional(vec![Value::Foreign(Rc::new(source))]);
        let result = vm.call_value(extend.clone(), args);
        if fail {
            assert!(result.unwrap_err().contains("row failure"));
        } else {
            assert!(matches!(result, Ok(Value::Unit)));
        }
        assert_eq!(eval(&mut vm, "rows").to_string(), "[[1], [2]]");
    }
}

#[test]
fn streamed_items_include_the_destination_in_the_nesting_limit() {
    checked(
        r#"
let data: any = 0
for i in range(96) { data = [data] }
let target: [any] = []
assert(try { target.extend(data for i in range(1)); false } except as e { e.contains("nesting limit") })
assert(target == [])
"#,
    );
}

#[test]
fn unpacking_snapshots_reused_rows_before_the_next_pull() {
    for assignment in [
        "first, last = rows",
        "first, ..._, last = rows",
        "let tail=[]; first, ...tail = rows; last = tail[0]",
        "let (x, y) = rows; first, last = x, y",
    ] {
        for fail in [false, true] {
            let mut vm = Interpreter::default();
            let rows = Rows {
                row: Rc::new(RefCell::new(vec![Value::Int(0)])),
                fail,
            };
            vm.set_foreign_module_loader(move |_| Ok(Value::Foreign(Rc::new(rows.clone()))));
            let source = format!(
                "use rows\nlet first,last=[7],[8]\ntry {{ {assignment} }} except as e {{ assert(e == \"row failure\") }}\n(first,last)"
            );
            let ast = u_syntax::parse("rows.u", &source).unwrap();
            let result = vm.run(&ast, "rows.u", &source).unwrap();
            let expected = if fail { "([7], [8])" } else { "([1], [2])" };
            assert_eq!(result.to_string(), expected, "{assignment}");
        }
    }
}
