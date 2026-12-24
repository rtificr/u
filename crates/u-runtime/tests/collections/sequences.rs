//! The general stack VM and the interpreter share native sequence operators.
use super::{Interpreter, Value, execute, reject, run};
use std::{any::Any, rc::Rc};
use u_runtime::{
    Engine,
    foreign::{CallArgs, ForeignValue},
};
use u_syntax::BinaryOp;

const ENGINES: [Engine; 3] = [Engine::Auto, Engine::Interpreter, Engine::Bytecode];

#[test]
fn operators_match_on_the_stack_and_in_the_interpreter() {
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let source = r#"
let count = 2
let items: any = [1, 3]
let text = "é🌱"
let row = ("x", false)
let width: any = 3
(items * count, count * items, text * 3, 3 * text,
 row * 2, count * row, (0,) + row * 2 + (1,), width * [true], [0] * 2 ** 2)
"#;
        let result = execute(&mut vm, source).unwrap();
        assert_eq!(
            result.to_string(),
            "([1, 3, 1, 3], [1, 3, 1, 3], é🌱é🌱é🌱, é🌱é🌱é🌱, (x, false, x, false), (x, false, x, false), (0, x, false, x, false, 1), [true, true, true], [0, 0, 0, 0])",
            "{engine:?}"
        );
        let empty = execute(&mut vm, "row * 0 + -1 * row").unwrap();
        assert!(matches!(empty, Value::Tuple(items) if items.is_empty()));
        let source = r#"
let hi = 9223372036854775807
let lo = -9223372036854775808
([] * hi, hi * "", (row * 0) * hi, hi * (row * 0), lo * [1], text * lo, row * lo)
"#;
        assert_eq!(
            execute(&mut vm, source).unwrap().to_string(),
            "([], , (), (), [], , ())"
        );
    }
    assert_eq!(
        run(r#"
let empty = (1,) * 0
(len(empty), bool(empty), empty == (), collect(empty), (1,) + empty, empty + (2,))
"#),
        "(0, false, false, [], (1,), (2,))"
    );
}

#[test]
fn copied_rows_are_independent_but_references_objects_and_cursors_are_shared() {
    assert_eq!(
        run(r#"
let source = [{"ids": [1]}]
let doubled = 2 * source
doubled[0]["ids"].append(2)
let row = ([4],)
let pairs = row + row * 2
pairs[1].append(9)
class Marker { let x = 1 }
let marker = Marker()
let objects = [marker] * 2
objects[0].x = 5
let data = [3]
let links = [&data] * 2
links[0].append(7)
let cursor = range(5)
let cursors = 2 * (cursor,)
let append = [data.append] * 2
append[1](11)
(source[0]["ids"], doubled[0]["ids"], doubled[1]["ids"], row, pairs,
 marker.x, objects[1].x, *links[1], cursors[0].next(), cursors[1].next())
"#),
        "([1], [1, 2], [1], ([4],), ([4], [4, 9], [4]), 5, 5, [3, 7, 11], Some(0), Some(1))"
    );
}

#[test]
fn multiplication_evaluates_each_operand_once_and_compound_assignment_rebinds() {
    assert_eq!(
        run(r#"
let xs = [1]
let old = &xs[0]
let binding = &xs
let size = xs.len
let calls = 0
fn count() -> int { calls++; xs.append(8); 2 }
xs *= count()
*old = 9
binding.append(4)
let before = xs * count()
let after = count() * xs
let index = 0
let rows = [[1],[2]]
rows[index++] *= 3
let text = "ab"
text *= 2
let dims: any = (2, 3)
dims *= 2
dims += (4,)
(xs, *old, size(), calls, before, after, rows, index, text, dims)
"#),
        "([1, 1, 4, 8, 8], 9, 2, 3, [1, 1, 4, 1, 1, 4], [1, 1, 4, 8, 8, 1, 1, 4, 8, 8], [[1, 1, 1], [2]], 1, abab, (2, 3, 2, 3, 4))"
    );
    assert_eq!(
        run(r#"
let dims: (int,int) = (2,3)
let n: any = 2
let failed = try { dims *= n; false } except { true }
let numbers: [float] = [1] * 2
(failed, dims, numbers[0] / 2)
"#),
        "(true, (2, 3), 0.5)"
    );
}

#[test]
fn repetition_keeps_exact_native_operands_and_existing_protocols() {
    for expr in [
        "true * [1]",
        "[1] * false",
        "2.0 * (1,)",
        r#""x" * 2.0"#,
        "[1] * [1]",
        "2 * ()",
        "() * 2",
        "let xs = [1]; (&xs) * 2",
        "2 * {1: 2}",
    ] {
        reject(expr, "invalid operands for Mul");
    }
    for expr in ["(1,) + ()", "() + (1,)", "(1,) + [2]", "[2] + (1,)"] {
        reject(expr, "invalid operands for Add");
    }
    reject(
        "let n = 2; let times = n.mul; let arg:any=[1]; times(arg)",
        "expected int",
    );
    assert_eq!(
        run(r#"
class Source {}
impl Mul<[int],str> for Source { fn mul(other:[int])->str: "custom" }
(Source() * [1], 3 * 4, 2.5 * 3, 3.mul(5))
"#),
        "(custom, 12, 7.5, 15)"
    );
}

#[test]
fn budgets_bound_nested_payloads_and_preserve_span_and_storage_on_failure() {
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        for (expr, limit) in [
            ("[1] * 1000001", "values"),
            ("9223372036854775807 * (1,2,3)", "values"),
            ("[([1] * 1024,)] * 1024", "values"),
            (r#""🌱" * 16777217"#, "string bytes"),
            (r#"9223372036854775807 * "abc""#, "string bytes"),
            (r#"("a" * 8192,) * 8193"#, "string bytes"),
        ] {
            let source = format!("42; {expr}");
            let err = execute(&mut vm, &source).unwrap_err();
            assert!(
                err.message.starts_with("sequence result exceeds"),
                "{engine:?}: {err}"
            );
            assert!(err.message.ends_with(limit), "{engine:?}: {err}");
            assert_eq!(&source[err.span.offset()..][..err.span.len()], expr);
        }
    }
    for expr in [
        r#"[{"a" * 8192: 1}] * 8193"#,
        r#"[Some("a" * 8192)] * 8193"#,
        r#"[("a" * 8192).strip] * 8193"#,
        r#"let k="a"*8192; let map={k:0}; [&map[k]]*8193"#,
    ] {
        reject(expr, "string bytes");
    }
    reject("[Some([1] * 1024)] * 1024", "1000000 values");
    reject("[Some] * 600000", "1000000 values");
    assert_eq!(
        run(r#"
let xs = [1,2]
let slot = &xs[0]
let n = 1000000
let failed = try { xs *= n++; false } except { true }
*slot = 9
(failed, xs, n)
"#),
        "(true, [9, 2], 1000001)"
    );
}

struct Host;
impl ForeignValue for Host {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        unreachable!()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        unreachable!()
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        unreachable!()
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        unreachable!()
    }
    fn as_index(&self) -> Result<i64, String> {
        panic!("foreign operands own dispatch")
    }
    fn binary(&self, op: BinaryOp, other: Value, reverse: bool) -> Result<Value, String> {
        Ok(Value::Str(format!("{op:?} {reverse} {other}")))
    }
}

#[test]
fn foreign_operands_keep_direct_and_reflected_dispatch() {
    let mut vm = Interpreter::default();
    vm.set_foreign_module_loader(|_| Ok(Value::Foreign(Rc::new(Host))));
    let result = execute(
        &mut vm,
        r#"
use host
([1] * host, host * "x", (1,) + host, host + (2,), host * 2, 2 * host)
"#,
    )
    .unwrap();
    assert_eq!(
        result.to_string(),
        "(Mul true [1], Mul false x, Add true (1,), Add false (2,), Mul false 2, Mul true 2)"
    );
}
