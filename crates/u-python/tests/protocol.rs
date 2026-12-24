use std::path::Path;
use u_runtime::{Interpreter, Value, foreign::CallArgs};

fn execute(source: &str) -> Result<Value, String> {
    let program = u_syntax::parse("protocol.u", source)
        .map_err(|err| format!("parse error: {}", err.message))?;
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    u_python::configure(Some(&folder), None)?;
    let mut interpreter = Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_configured);
    interpreter.set_exception_handler(u_python::PythonExceptions);
    interpreter
        .run(&program, "protocol.u", source)
        .map_err(|err| err.message)
}
fn run(source: &str) -> String {
    execute(source)
        .unwrap_or_else(|e| panic!("{source}\n{e}"))
        .to_string()
}
fn reject(source: &str, message: &str) {
    let error = execute(source).unwrap_err();
    assert!(error.contains(message), "expected {message} in {error}");
}

#[test]
fn keeps_exact_values_and_numeric_subtypes() {
    assert_eq!(
        run(r#"
use builtins
use decimal
use fractions.Fraction
use interop_probe as p
let big = builtins.int("9223372036854775809")
let ratio = Fraction(1, 3)
let dec = decimal.Decimal("0.1")
(big + 2, ratio.numerator, ratio.denominator, dec.as_tuple().exponent, p.DerivedInt(42).answer())
"#),
        "(9223372036854775811, 1, 3, -1, 42)"
    );
    assert_eq!(
        run(r#"
use interop_probe.Number
let x = Number(5)
let flag = if Number(0): 1 else: 0
((x * 3).n, (14 - x).n, (-x).n, (x == 5).n, flag)
"#),
        "(15, 9, -5, 42, 0)"
    );
}

#[test]
fn attached_objects_support_iteration_read_write_and_raw_identity() {
    assert_eq!(
        run(r#"
use python
use builtins
let a = python.call_raw(builtins.list, [1, 2, 3])
a[1] = 4
a.append(8)
let total = 0
for x in a { total = total + x }
(total, len(a), a[-1])
"#),
        "(16, 4, 8)"
    );
    assert_eq!(
        run(r#"
use python
use types
let obj = types.SimpleNamespace(samples: [1, 2])
let a = python.get_raw(obj, "samples")
a.append(3)
obj.samples
"#),
        "[1, 2, 3]"
    );
}

#[test]
fn container_conversion_preserves_graphs_or_fails_clearly() {
    assert_eq!(
        run(r#"
use interop_probe as p
let a = p.cycle()
let b = p.aliases()
let mapping = p.bad_keys()
(p.graph_survived(a), p.graph_survived(b), mapping[(2, 3)], p.depth(p.deep()))
"#),
        "(true, true, 42, 1024)"
    );
    reject(
        r#"use python; python.repr({true: "bool", 1: "int"})"#,
        "collide",
    );
    reject("use python; python.next(python.iter([]))", "StopIteration");
    assert_eq!(run("use python; python.repr(python.tuple([]))"), "()");
}

#[test]
fn container_annotations_copy_aliased_graphs_by_value() {
    run(r#"
use interop_probe as p
use python
let records = p.repeated_records()
let batch: [(str, int)] = records
assert(batch == [("mic", 0), ("mic", 0), ("screen", 1)])
let original = p.shared_batch()
let rows: Dict<str, (Dict<str,[int]>, Dict<str,[int]>)> = original
let (left, right) = rows["batch"]
left["label"].append(9)
assert(left["label"] == [4, 9] && right["label"] == [4])
assert(original["batch"][0]["label"] == [4])
let original_tuple = python.item_raw(original, "batch")
let pair: (Dict<str,[int]>, Dict<str,[int]>) = original_tuple
assert(pair[0]["label"] == pair[1]["label"])
let a = p.aliases()
let copy: [[int]] = a
copy[0].append(42)
assert(copy[0] == [42] && copy[1] == [] && p.graph_survived(a))
let kept = python.keep([1, 2])
let numbers: [float] = kept
numbers[0] = 3.5
assert(numbers[0] == 3.5 && kept[0] == 1)
"#);
}

#[test]
fn container_snapshots_reject_unsupported_graphs_without_partial_values() {
    for (annotation, source, message) in [
        ("[any]", "cycle", "cyclic"),
        ("[any]", "deep", "depth"),
        ("[any]", "hidden_size", "one million"),
        ("Dict<int, int>", "bad_keys", "dictionary key"),
    ] {
        reject(
            &format!("use interop_probe as p\nlet items: {annotation} = p.{source}()"),
            message,
        );
    }
    reject(
        "use python\nlet kept = python.keep([1,2])\nlet snapshot: &[int] = &kept",
        "incompatible storage",
    );
}

#[test]
fn callback_mismatches_show_the_nested_argument_and_actual_python_type() {
    let err = execute(
        r#"
use interop_probe as p
fn rows(records: [(str,int)]) -> int: len(records)
p.typed_failure(rows)
"#,
    )
    .unwrap_err();
    assert!(
        err.contains("records[2][1]: expected int, found interop_probe.Number"),
        "{err}"
    );
    assert!(!err.contains("private-sample"));
}

#[test]
fn user_source_named_like_the_callback_site_keeps_its_own_diagnostics() {
    let mut interpreter = Interpreter::default();
    let file = "<foreign callback>";
    let source = r#"fn size(x:int) -> int:x; size("wrong")"#;
    let program = u_syntax::parse(file, source).unwrap();
    let error = interpreter.run(&program, file, source).unwrap_err();
    assert_eq!(error.message, "expected int, found str");

    let source = "size";
    let program = u_syntax::parse(file, source).unwrap();
    let function = interpreter.run(&program, file, source).unwrap();
    let error = interpreter
        .call_value(function, CallArgs::positional([Value::Str("wrong".into())]))
        .unwrap_err();
    assert_eq!(error, "x: expected int, found str (<foreign callback>:1)");
}

#[test]
fn callbacks_use_the_original_interpreter_and_can_reenter_python() {
    assert_eq!(
        run(r#"
use interop_probe as p
let factor = 6
fn f(value: int) -> any {
    use math
    use builtins
    use python
    let squares = python.list(builtins.map(|x: int| x * x, [value]))
    math.sqrt(squares[0]) * factor
}
p.call_twice(f)
"#),
        "42"
    );
    assert_eq!(
        run(r#"
use python
use builtins
class Twice {}
impl fn(n: int) -> int for Twice { n * 2 }
python.list(builtins.map(Twice(), [20, 21]))
"#),
        "[40, 42]"
    );
    reject(
        r#"
use python
use builtins
fn echo(x: int) -> int: x
python.list(builtins.map(echo, ["x"]))
"#,
        "int",
    );
}

#[test]
fn callback_metadata_and_copies_belong_to_the_live_wrapper() {
    run(r#"
use gc
use interop_probe as p
use operator
class Scorer {}
impl fn(x: int) -> int for Scorer { x }
let factor = 1
fn score(x: int) -> int: x * factor
let handle = p.inspect_callback_metadata(score, Scorer())
assert(operator.is_(handle, score) && handle._registered)
factor = 6
assert(handle(7) == 42)
assert(p.inspect_callback_on_worker(score) == 1)
fn another(x: int) -> int: x
let reference = p.callback_cycle(another)
gc.collect()
assert(reference() == ())
assert(another(42) == 42)
"#);
}

#[test]
fn callbacks_cannot_cross_threads_or_outlive_the_owner() {
    reject(
        "use interop_probe as p\np.call_on_worker(|n: int| n + 1)",
        "owning interpreter thread",
    );
    let Value::Foreign(callback) =
        execute("use interop_probe as p\np.identity(|n: int| n + 1)").unwrap()
    else {
        panic!("expected Python handle")
    };
    let error = callback
        .call(CallArgs::positional([Value::Int(2)]))
        .unwrap_err();
    assert!(error.contains("expired"), "{error}");
    let error = callback.get_member("__dict__").unwrap_err();
    assert!(error.contains("expired"), "{error}");
}

#[test]
fn contexts_keywords_and_errors_use_python_semantics() {
    assert_eq!(
        run(r#"
use python
use interop_probe as p
let ctx = p.Context()
let n = python.with_context(ctx, |item: int| item + 1)
let keyword = python.invoke(p.as_keyword, [], {"class": 7})
(n, ctx.closed, keyword)
"#),
        "(42, true, 7)"
    );
    reject("use interop_probe as p\np.fails()", "interop_probe.py");
    reject(
        "use interop_probe as p\np.fails()",
        "ValueError: bad argument from probe",
    );
    reject("use interop_broken.f", "test_missing_transitive_dependency");
}

#[test]
fn lazy_iteration_preserves_none_versus_stop_iteration() {
    assert_eq!(
        run(r#"
use itertools
let n = 0
for v in itertools.repeat((), 3) { n++ }
n
"#),
        "3"
    );
}

#[test]
fn missing_site_packages_is_reported_without_guessing_a_different_version() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let error = u_python::configure(None, Some(&folder)).unwrap_err();
    assert!(error.contains("compatible Python"), "{error}");
}

#[test]
fn tags_and_instances_keep_their_identity_through_python_containers() {
    assert_eq!(
        run(r#"
use python
use builtins
python.list(builtins.map(Some, [1, 2]))
"#),
        "[Some(1), Some(2)]"
    );
    assert_eq!(
        run(r#"
use interop_probe as p
class Box { let n = 1 }
let original = Box()
let returned = p.identity(original)
returned.n = 42
original.n
"#),
        "42"
    );
}

#[test]
fn python_can_read_and_update_a_user_defined_sequence() {
    assert_eq!(
        run(r#"
use interop_probe as p
class Data {
    let last = 0
    fn __len__() -> int: 3
    fn scale(x: int) -> int: x * 6
    fn __getitem__(i: int) -> int: i + 10
}
let data = Data()
let values = p.consume_dataset(data)
(values, data.last)
"#),
        "((3, 11, 42), 11)"
    );
}

#[test]
fn multidimensional_indexes_and_operators_dispatch_to_python() {
    assert_eq!(
        run(r#"
use interop_probe.Number
let obj = Number(7)
let keys = obj[0, 1:5:2, ::-1]
(obj @ 3, keys)
"#),
        "((7, 3), (0, slice(1, 5, 2), slice(None, None, -1)))"
    );
    assert_eq!(run("use decimal.Decimal\nDecimal(3) ** 2"), "Decimal('9')");
}

#[test]
fn binary_and_membership_slots_reenter_u_with_the_same_live_object() {
    run(r#"
use builtins
use operator
use interop_probe as p
let count = 0
fn twice(n: int) -> int {
    count++
    n * 2
}
class Triple { let calls = 0 }
impl fn(n: int) -> int for Triple {
    self.calls++
    n * 3
}

# This module-level registry was imported without a callback owner.
p.handlers.remember(twice)
assert(twice in p.handlers)
let (same, answer) = p.handlers @ twice
assert(operator.is_(same, twice) && answer == 42)
assert(twice @ p.handlers == 14)
assert(count == 3)

let obj = Triple()
assert(obj not in p.handlers)
p.handlers.remember(obj)
assert(obj in p.handlers)
let (returned, value) = p.handlers @ obj
fn calls(triple: Triple) -> int: triple.calls
assert(value == 63 && operator.is_(returned, obj) && calls(returned) == 3)
assert(returned @ p.handlers == 21)
assert(obj.calls == 4)

let error = builtins.ValueError("transform failed")
fn fail(n: int) -> int: raise error
let binary = try { p.handlers @ fail; false }
    except builtins.ValueError as cause { operator.is_(cause, error) }
let member = try { fail in p.handlers; false }
    except builtins.ValueError as cause { operator.is_(cause, error) }
assert(binary && member)
assert(obj in p.handlers && obj.calls == 5)
p.handlers.remember(())
"#);
}

#[test]
fn host_binary_and_membership_still_work_without_a_session() {
    use u_runtime::foreign::BinaryOp;
    let Value::Foreign(number) = execute("use fractions.Fraction; Fraction(3, 2)").unwrap() else {
        panic!("expected a Python fraction")
    };
    assert!(matches!(
        number.binary(BinaryOp::Lt, Value::Int(1), true),
        Ok(Value::Bool(true))
    ));
    let Value::Foreign(items) = execute("use builtins; builtins.range(3)").unwrap() else {
        panic!("expected a Python range")
    };
    assert!(items.contains(Value::Int(2)).unwrap());
}

#[test]
fn callable_indices_use_the_live_interpreter_and_preserve_exceptions() {
    run(r#"
use builtins
use operator
use interop_probe as p
fn twice(n: int) -> int: n * 2
assert(p.callback_index[twice] == 40)
assert(p.callback_index[twice, 2] == 42)
let slot = p.CallbackIndex()
slot[twice] += 2
assert(slot.value == 42)
let pointer = &slot[twice]
assert(*pointer == 84)
let error = builtins.ValueError("selector failed")
fn fail(n: int) -> int: raise error
let propagated = try { p.callback_index[fail]; false }
    except builtins.ValueError as caught { operator.is_(error, caught) }
assert(propagated)
assert(p.callback_index[twice] == 40)
"#);
}

#[test]
fn nested_writes_keep_storage_and_evaluate_each_receiver_once() {
    run(r#"
use python
use interop_probe.NestedReceiver
let state = NestedReceiver()
let snapshot = state.groups
snapshot[0]["count"] = 999
assert(state.payload[0]["count"] == 3)
let calls = 0
fn select() -> int { calls++; 0 }
state.groups[select()]["count"] += 4
assert(state.reads == 2 && calls == 1)
assert(state.payload[0]["count"] == 7)
state[select]["row"][1:] = [4, 5, 6]
assert(calls == 2)
assert(state.payload[0]["row"] == [1, 4, 5, 6])

# The right side may rebind the property, but the write targets the
# location resolved before that call.
let original = python.get_raw(state, "payload")
fn replace() -> int { state.payload = [{"count": 31}]; 12 }
state.groups[select()]["count"] += replace()
assert(state.reads == 3 && calls == 3)
assert(original[0]["count"] == 19)
assert(state.payload[0]["count"] == 31)

let slot = &state.groups[0]["count"]
*slot = 42
assert(state.payload[0]["count"] == 42)
assert(state.reads == 4)
assert(snapshot[0]["count"] == 999)
"#);
}

#[test]
fn nested_item_paths_keep_native_and_host_value_boundaries_separate() {
    run(r#"
use types
use python
let handle = python.keep({"a": ([{"x": 1}], 2)})
let mixed = [handle]
mixed[0]["a"][0][0]["x"]++
assert(handle["a"][0][0]["x"] == 2)
let rows = [{"x": 1}]
rows[0]["x"] += 1
assert(rows == [{"x": 2}])
let obj = types.SimpleNamespace(data: {"n": 1})
let ref = &obj
ref.data["n"] += 2
assert(obj.data["n"] == 3)
"#);
}

#[test]
fn item_assignment_has_a_real_python_caller_frame() {
    assert_eq!(
        run("use interop_probe.FrameAware\nlet obj = FrameAware()\nobj[36] = 6\nobj.result"),
        "42"
    );
}

#[test]
fn python_subclass_descriptors_bind_the_receiver_and_dispatch_back_into_u() {
    assert_eq!(
        run(r#"
use python
use collections.UserList
fn score(items: any, factor: int) -> int: items[1] * factor
let ScoredList = python.subclass("ScoredList", UserList, {"score": score})
let obj = ScoredList([2, 7])
(obj.score(factor: 6), python.isinstance(obj, UserList))
"#),
        "(42, true)"
    );
}

#[test]
fn native_iterators_are_lazy_in_python_and_exhaustion_is_unambiguous() {
    assert_eq!(
        run(r#"
use python
use itertools
let numbers = range(1, 1000000000)
let prefix = python.list(itertools.islice(numbers, 3))
let single = python.iter([()])
let first = python.try_next(single)
let end = python.try_next(single)
(prefix, numbers.next(), first, end)
"#),
        "([1, 2, 3], Some(4), (true, ()), (false, ()))"
    );
    assert_eq!(
        run(r#"
use python
class Sequence {
    fn __len__() -> int: 4
    fn __getitem__(index: int) -> int: index * 2
}
class Stream { fn __iter__() -> Iterator<int>: range(3, 5) }
(python.list(Sequence()), python.list(Stream()))
"#),
        "([0, 2, 4, 6], [3, 4])"
    );
}

#[test]
fn lazy_map_and_filter_share_native_and_python_pull_state() {
    assert_eq!(
        run(r#"
use interop_probe as p
use itertools
use operator
use python
let left = p.ShadowedNext()
let right = itertools.count(1)
let pairs = map(operator.add, left, right)
let first = python.next(pairs)
let selected = filter(|n: int| n % 2 == 0, pairs)
let second = next(selected, -1)
let end = python.try_next(selected)
(first, second, end, pairs.next(), next(right))
"#),
        "(21, 24, (false, ()), None, 3)"
    );
    assert_eq!(
        run(r#"
use itertools
use python
let calls = 0
fn score(x: int) -> int { calls++; x + 10 }
let source = python.iter([1, 2, 3, 4, 5, 6])
let scores = map(score, source)
let even = filter(|n: int| n % 2 == 0, scores)
let prefix = python.list(itertools.islice(even, 2))
(prefix, calls, next(source), next(scores), calls)
"#),
        "([12, 14], 4, 5, 16, 5)"
    );
}

#[test]
fn callable_iterators_stop_before_the_sentinel_and_preserve_unit_rows() {
    assert_eq!(
        run(r#"
use python
let commands = python.iter([(), 7, 9, 11])
let source = iter(commands.__next__, 9)
let first = source.next()
let second = python.next(source)
let stop = next(source, 42)
(first, second, stop, python.try_next(source), next(commands))
"#),
        "(Some(()), 7, 42, (false, ()), 11)"
    );
    assert_eq!(
        run(r#"
use builtins
use io
use python
let file = io.StringIO(" audio\n\n video ")
let lines = iter(file.readline, "")
let labels = filter((), map(builtins.str.strip, lines))
(next(labels), python.list(labels), lines.next())
"#),
        "(audio, [video], None)"
    );
}

#[test]
fn strict_map_mismatch_precedes_the_default_and_leaves_later_inputs_untouched() {
    assert_eq!(
        run(r#"
use python
fn total(a: int, b: int, c: int) -> int: a + b + c
let a = python.iter([1, 2, 3])
let b = python.iter([10])
let c = python.iter([100, 200, 300])
let sums = map(total, a, b, c, strict: true)
let row = python.next(sums)
let reason = try { next(sums, 0); "" } except as message { message }
(row, reason, next(a), next(c))
"#),
        "(111, map() argument 2 is shorter than argument 1, 3, 200)"
    );
}

#[test]
fn supplier_stop_iteration_is_exhaustion_but_callback_failure_is_visible() {
    assert_eq!(
        run(r#"
use builtins
use functools
use interop_probe as p
use operator
use python
let error = builtins.StopIteration("inner")
let supplier = iter(functools.partial(p.raise_error, error), 7)
let fallback = next(supplier, 42)
let mapped = map(p.raise_error, python.iter([error]))
let same = try { next(mapped, 0); false }
    except builtins.StopIteration as caught { operator.is_(caught, error) }
let selected = filter(p.raise_error, python.iter([error]))
let attempt = python.try_call(builtins.next, selected, 0)
(fallback, supplier.next(), same, attempt[0], operator.is_(attempt[1].__cause__, error))
"#),
        "(42, None, true, false, true)"
    );
}

#[test]
fn retained_builtin_containers_can_be_mutated_then_converted_deliberately() {
    assert_eq!(
        run(r#"
use python
let obj = python.keep({"key": [3]})
let a = python.item_raw(obj, "key")
a.append(4)
python.convert(a)
"#),
        "[3, 4]"
    );
}

#[test]
fn embedded_host_graphs_preserve_aliases_across_arguments_and_terminate_on_cycles() {
    use std::{cell::RefCell, rc::Rc};
    let values = Rc::new(RefCell::new(vec![Value::Int(1)]));
    let array = Value::Array(values.clone());
    let Value::Foreign(is) = u_python::import_configured("operator.is_").unwrap() else {
        panic!()
    };
    assert!(matches!(
        is.call(CallArgs::positional([array.clone(), array.clone()]))
            .unwrap(),
        Value::Bool(true)
    ));
    values.borrow_mut().push(array.clone());
    let Value::Foreign(repr) = u_python::import_configured("builtins.repr").unwrap() else {
        panic!()
    };
    let text = repr.call(CallArgs::positional([array])).unwrap();
    values.borrow_mut().clear();
    assert_eq!(text.to_string(), "[1, [...]]");
}

#[test]
fn try_call_preserves_exceptions_and_arbitrary_keywords() {
    assert_eq!(
        run(r#"
use python
use builtins
use json
let parsed = python.try_call(json.loads, "{\"n\":42}")
let failed = python.try_call(json.loads, "<invalid>")
let keyword = python.try_call(builtins.dict, function: 13)
(parsed[0], parsed[1]["n"], failed[0], python.isinstance(failed[1], json.JSONDecodeError), keyword[1]["function"])
"#),
        "(true, 42, false, true, 13)"
    );
    reject(
        "use sys\nuse python\npython.try_call(sys.exit, 2)",
        "SystemExit",
    );
}

#[test]
fn python_can_use_both_sequence_and_call_protocols_on_one_u_instance() {
    assert_eq!(
        run(r#"
use interop_probe as p
use builtins
class Data {
    let values = [2, 3]
    fn __len__() -> int: len(self.values)
    fn __getitem__(i: int) -> int: self.values[i]
    fn __setitem__(i: int, item: int) { self.values[i] = item }
}
impl fn(value: int) -> int for Data { value * 2 }
let data = Data()
let result = p.consume_callable_dataset(data)
result[2].values[1] = 4
(result[0], result[1], data.values, builtins.callable(data))
"#),
        "(2, 42, [21, 4], true)"
    );
    reject(
        "use builtins\nclass Bad { fn __len__() -> str: \"wrong\" }\nbuiltins.bool(Bad())",
        "__len__ must return int",
    );
}

#[test]
fn user_defined_u_iterators_and_iterables_feed_python_one_value_at_a_time() {
    assert_eq!(
        run(r#"
use python
use itertools
class Counter { let n = 0 }
impl Iterator<int> for Counter {
    fn next() -> Option<int> {
        self.n++
        if self.n < 4: Some(self.n) else: None
    }
}
class Sequence {}
impl Iterable<int> for Sequence {
    fn iter() -> Iterator<int>: Counter()
}
let counter = Counter()
let prefix = python.list(itertools.islice(counter, 2))
let third = python.next(counter)
let end = python.try_next(counter)
let sequence = Sequence()
(prefix, third, end, python.list(sequence), python.list(sequence))
"#),
        "([1, 2], 3, (false, ()), [1, 2, 3], [1, 2, 3])"
    );
    assert_eq!(
        run(r#"
use python
use builtins
class Once { let done = false }
impl Iterator<()> for Once {
    fn next() -> Option<()> {
        if self.done { return None }
        self.done = true
        Some(())
    }
}
impl fn(n: int) -> int for Once { n * 2 }
let source = Once()
(python.try_next(source), python.try_next(source), python.list(builtins.map(source, [1, 2])))
"#),
        "((true, ()), (false, ()), [2, 4])"
    );
    reject(
        "use python\nclass Bad { fn __iter__() -> any: self }\npython.list(Bad())",
        "expected a U iterator",
    );
}

#[test]
fn signatures_describe_u_functions_bound_methods_classes_and_callable_objects() {
    assert_eq!(
        run(r#"
use interop_probe as p
use python
use collections.UserList
fn plus(x: int, y: int) -> int: x + y
fn score(items: any, scale: int) -> int: items[0] * scale
class Model {
    fn init(seed: int) {}
    fn scale(x: float) -> float: x * 2.0
}
impl fn(input: int) -> int for Model { input * 2 }
let model = Model(42)
let Scored = python.subclass("Scored", UserList, {"score": score})
(p.signature_of(plus), p.signature_of(Model), p.signature_of(model), p.signature_of(model.scale), p.signature_of(Scored([1]).score))
"#),
        "((plus, (x: int, y: int) -> int), (Model, (seed: int) -> 'Model'), (Model, (input: int) -> int), (scale, (x: float) -> float), (score, (scale: int) -> int))"
    );
}

#[test]
fn raw_adapters_keep_identity_in_callbacks_iterators_and_status_pairs() {
    assert_eq!(
        run(r#"
use interop_probe as p
use python
use operator
fn edit(items: any, other: any) -> any {
    items.append(2)
    other.append(3)
    items
}
let callback = python.callback_raw(edit)
let original = python.keep([42])
let attempt = python.try_call_raw(p.identity, original)
let failed = python.try_call_raw(p.fails)
let result = python.invoke_raw(p.identity, [], {"x": original})
let values = python.iter_raw([original])
let first = python.next(values)
first.append(43)
(p.mutate_through_callback(callback), attempt[0], operator.is_(attempt[1], original),
 failed[0], operator.is_(result, original), python.convert(original), python.try_next(values))
"#),
        "((true, [1, 2, 3]), true, true, false, true, [42, 43], (false, ()))"
    );
}

#[test]
fn nested_callbacks_propagate_original_exception_type_identity_and_traceback() {
    assert_eq!(
        run(r#"
use interop_probe as p
use python
use builtins
fn fail(error: any) -> any: p.raise_error(error)
fn relay(error: any) -> any: p.identity(fail)(error)
let result = python.try_call(relay, builtins.IndexError(42))
let wrong = python.try_call(|x: int| x, "bad")
(p.checked_exception(relay), result[0], python.isinstance(result[1], builtins.IndexError), python.isinstance(wrong[1], builtins.RuntimeError))
"#),
        "(true, false, true, true)"
    );
    reject(
        "use sys\nuse python\nfn stop() -> any: sys.exit(7)\npython.try_call(stop)",
        "SystemExit",
    );
}

#[test]
fn context_hooks_route_errors_only_to_the_active_manager() {
    let Value::Foreign(outer) = execute("use interop_probe as p\np.Watching(true)").unwrap() else {
        panic!()
    };
    let Value::Foreign(inner) = execute("use interop_probe as p\np.Watching()").unwrap() else {
        panic!()
    };
    outer.enter_context().unwrap();
    inner.enter_context().unwrap();
    let message = execute("use interop_probe as p\np.fails()").unwrap_err();
    assert!(!inner.exit_context(Some(&message)).unwrap());
    assert!(outer.exit_context(Some(&message)).unwrap());
    let first = inner.get_member("seen").unwrap();
    let second = outer.get_member("seen").unwrap();
    assert_eq!(first.to_string(), "[ValueError('bad argument from probe')]");
    assert_eq!(first.to_string(), second.to_string());
    // An unrelated diagnostic in a fresh scope never revives an old error.
    inner.enter_context().unwrap();
    assert!(!inner.exit_context(Some(&message)).unwrap());
    assert!(
        inner
            .get_member("seen")
            .unwrap()
            .to_string()
            .contains("RuntimeError(")
    );
    outer.enter_context().unwrap();
    assert!(!outer.exit_context(None).unwrap());
}

#[test]
fn keyword_expansion_preserves_python_mapping_order_and_shared_values() {
    let Value::Foreign(mapping) = execute("use interop_probe as p\np.KeywordMap()").unwrap() else {
        panic!()
    };
    let mut args = CallArgs::default();
    args.named.extend(mapping.keyword_items().unwrap());
    let Value::Foreign(receiver) =
        u_python::import_configured("interop_probe.keyword_aliases").unwrap()
    else {
        panic!()
    };
    assert_eq!(
        receiver.call(args).unwrap().to_string(),
        "([second, first], true)"
    );
    assert_eq!(mapping.get_member("shared").unwrap().to_string(), "[2, 4]");
    for (source, expected) in [
        (
            "use python\npython.keep({42: 2})",
            "keyword names must be strings",
        ),
        ("use python\npython.keep([])", "requires a mapping"),
    ] {
        let Value::Foreign(value) = execute(source).unwrap() else {
            panic!()
        };
        let error = value.keyword_items().unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn retained_registrations_reuse_only_live_python_wrappers() {
    assert_eq!(
        run(r#"
use interop_probe as p
fn process(value: int) -> int: value
class Model { fn step(index: int) -> int: index }
let model = Model()
let other = Model()
let stream = range(1, 5)
let hooks = p.Registration()
hooks.register(process, model, Model, model.step, stream)
let same = hooks.unregister(process, model, Model, model.step, stream)
let released = hooks.expired()
hooks.register(model.step)
let mixed = hooks.unregister(other.step)
(same, released, mixed, hooks.expired())
"#),
        "(true, true, false, true)"
    );
}

#[test]
fn a_live_wrapper_never_crosses_interpreter_lifetimes() {
    let mut owner = Interpreter::default();
    let mut second = Interpreter::default();
    let source = "fn identity(x: int) -> int: x\nidentity";
    let program = u_syntax::parse("callback.u", source).unwrap();
    let function = owner.run(&program, "callback.u", source).unwrap();
    let keep = u_python::import_configured("python.keep").unwrap();
    let wrap = |vm: &mut Interpreter| {
        vm.call_value(keep.clone(), CallArgs::positional([function.clone()]))
            .unwrap()
    };
    let first = wrap(&mut owner);
    let other = wrap(&mut second);
    let Value::Foreign(is) = u_python::import_configured("operator.is_").unwrap() else {
        panic!()
    };
    let same = |a: &Value, b: &Value| {
        is.call(CallArgs::positional([a.clone(), b.clone()]))
            .unwrap()
            .to_string()
    };
    assert_eq!(same(&first, &other), "false");
    assert_eq!(same(&first, &wrap(&mut owner)), "true");
    assert_eq!(same(&other, &wrap(&mut second)), "true");
    let Value::Foreign(convert) = u_python::import_configured("python.convert").unwrap() else {
        panic!()
    };
    for returned in [first.clone(), Value::Tuple(vec![first.clone()])] {
        let error = convert
            .call_with_context(CallArgs::positional([returned]), &second.callback_context())
            .unwrap_err();
        assert!(error.contains("different U interpreter"), "{error}");
    }
    drop(owner);
    let Value::Foreign(expired) = first else {
        panic!()
    };
    assert!(
        expired
            .call(CallArgs::positional([Value::Int(1)]))
            .unwrap_err()
            .contains("expired")
    );
    assert_eq!(same(&other, &wrap(&mut second)), "true");
}

#[test]
fn inspect_defaults_are_inert_and_dynamic_arguments_preserve_order_and_identity() {
    assert_eq!(
        run(r#"
use interop_probe as p
use python
let calls = 0
fn default_scale() -> int { calls++; 6 }
fn apply(value: int, scale: int = default_scale()) -> int: value * scale
let info = p.signature_of(apply)
let before = calls
let callback = python.keep(apply)
let chosen = callback(...[7], ...:{"scale": 3})
let derived = callback(value: 7)
let options = p.KeywordMap()
let named = p.keyword_aliases(...:options)
(info, before, chosen, derived, calls, named, options.shared)
"#),
        "((apply, (value: int, scale: int = Ellipsis) -> int), 0, 21, 42, 1, ([second, first], true), [2, 4])"
    );
}

#[test]
fn managers_exit_on_control_transfer_and_relay_suppressed_and_replaced_errors() {
    assert_eq!(
        run(r#"
use interop_probe as p
use builtins
use contextlib
use operator
fn early(manager: any) -> int {
    with manager as value { return value + 1 }
    0
}
let scope = p.Context()
let value = early(scope)
let outer = p.Watching(true)
let inner = p.Watching()
with outer { with inner { p.fails() } }
let same = operator.is_(outer.seen[0], inner.seen[0])
let replaced = p.Watching(false, true)
with outer { with replaced { p.fails() } }
let chained = operator.is_(outer.seen[1].__context__, replaced.seen[0])
let cause = builtins.type(outer.seen[1].__context__).__name__
let watch = p.Registration()
with contextlib.suppress(builtins.ValueError) { watch.fail() }
(value, scope.closed, same, chained, cause, watch.expired())
"#),
        "(42, true, true, true, ValueError, true)"
    );
}

#[test]
fn iteration_uses_python_type_slots_even_if_instance_shadows_next() {
    assert_eq!(
        run(
            "use interop_probe as p\nlet total = 0\nfor value in p.ShadowedNext() { total += value }\ntotal"
        ),
        "42"
    );
}

#[test]
fn raw_context_entries_preserve_mutations_and_suppression_clears_exit_status() {
    assert_eq!(
        run(r#"
use contextlib
use builtins
use sys
use python
use operator
let original = python.keep([1])
let same = false
with python.context_raw(contextlib.nullcontext(original)) as values {
    values.append(2)
    same = operator.is_(values, original)
}
with contextlib.suppress(builtins.SystemExit) { sys.exit(7) }
(same, python.convert(original))
"#),
        "(true, [1, 2])"
    );
    assert_eq!(u_python::take_script_exit("Python SystemExit: 7"), None);
    let error = execute("use sys\nsys.exit(3)").unwrap_err();
    assert_eq!(u_python::take_script_exit(&error), Some(3));
}

#[test]
fn primitive_contracts_read_builtin_subclasses_without_invoking_cast_protocols() {
    assert_eq!(
        run(r#"
use interop_probe as p
use python
use operator
fn typed(x: float, y: int, z: str, b: bool) -> any: (x + 0.5, y + 1, z, b)
fn dynamic(x: any) -> any: x
let x = p.TypedFloat(1.5)
let call = python.keep(typed)
let out = call(x, p.TypedInt(41), p.TypedString("hello"), python.keep(true))
(out, operator.is_(dynamic(x), x), python.isinstance(x, p.TypedFloat))
"#),
        "((2, 42, hello, true), true, true)"
    );
    reject(
        "use interop_probe as p\nfn typed(x: float) -> float: x\ntyped(p.Number(2))",
        "expected float",
    );
    reject(
        "use python\nfn typed(x: int) -> int: x\ntyped(python.keep(true))",
        "expected int",
    );
}

#[test]
fn python_signature_bind_and_u_variadic_contracts_agree() {
    assert_eq!(
        run(r#"
use interop_probe as p
fn combine(x: int, /, y: int = 7, *values: int, scale: int, bias: int = 1, **notes: str) -> int {
    let total = x + y
    for n in values { total += n }
    total * scale + bias + len(notes)
}
p.bind_variadic(combine)
"#),
        "(27, 25)"
    );
    reject(
        r#"use python
fn count(*values: int) -> int: len(values)
python.keep(count)(1, "bad")"#,
        "expected int",
    );
    reject(
        r#"use python
fn count(**values: str) -> int: len(values)
python.keep(count)(ok: "yes", bad: 42)"#,
        "expected str",
    );
}

#[test]
fn forwarding_retained_variadic_inputs_preserves_aliases_order_and_duplicate_names() {
    assert_eq!(
        run(r#"
use python
use interop_probe as p
fn relay(receiver: any, /, *parts: any, **named: any) -> any {
    receiver(...parts, ...:named)
}
fn retain(receiver: any, /, *parts: any, **named: any) -> any {
    python.call_raw(receiver, ...parts, ...:named)
}
(p.forward_aliases(python.callback_raw(relay)), p.forward_aliases(python.callback_raw(retain)))
"#),
        "((false, [1, 42]), (true, [1, 42]))"
    );
}

#[test]
fn constructor_and_bound_signature_kinds_survive_python_descriptors() {
    assert_eq!(
        run(r#"
use python
use interop_probe as p
use collections.UserList
class Model {
    let base = 0
    fn init(start: int, /, *, bias: int = 1) { self.base = start + bias }
    fn score(x: int, /, *rest: int, scale: int, **flags: bool) -> int {
        (self.base + x + rest[0]) * scale + len(flags)
    }
}
fn score(items: any, /, *, factor: int) -> int: items[0] * factor
let Scored = python.subclass("Scored", UserList, {"score": score})
p.bind_methods(Model, Scored([6]).score)
"#),
        "(19, 42)"
    );
}

#[test]
fn unrepresentable_python_keyword_is_forwarded_without_renaming() {
    assert_eq!(
        run(r#"
use python
use interop_probe as p
fn apply(*, lambda: int, **extra: int) -> int: lambda + extra["lambda_"]
let value = python.invoke(apply, [], {"lambda": 40, "lambda_": 2})
(p.signature_of(apply), value)
"#),
        "((apply, (*args, **kwargs) -> int), 42)"
    );
}

#[test]
fn typed_handlers_match_actual_subclasses_and_validate_all_selectors() {
    assert_eq!(
        run(r#"
use builtins
use python
use interop_probe as p
let selected = try { raise builtins.IndexError }
    except builtins.ValueError { false }
    except (builtins.TypeError, builtins.LookupError) as error {
        python.isinstance(error, builtins.IndexError)
    }
let choices = python.keep((builtins.ValueError, builtins.KeyError))
let key = try { raise builtins.KeyError("missing") } except choices as e { e.args[0] }
let broken = try { raise p.BrokenError } except builtins.LookupError as e { e.args[0] }
let native = try { raise "U failure" } except builtins.BaseException { "wrong" } except as e { e }
(selected, key, broken, native)
"#),
        "(true, missing, exception constructor failed, U failure)"
    );
    for selector in [
        "builtins.int",
        "builtins.ValueError()",
        "(builtins.ValueError, builtins.int)",
        "(builtins.ValueError, (builtins.KeyError, builtins.TypeError))",
    ] {
        reject(
            &format!("use builtins\ntry {{ raise builtins.ValueError }} except {selector} {{ 0 }}"),
            "BaseException",
        );
    }
    reject("use builtins\nraise builtins.int", "BaseException");
}

#[test]
fn python_logging_sees_the_handled_error_and_exceptional_finally() {
    assert_eq!(
        run(r#"
use builtins
use json
use operator
use sys
use traceback
let original: any = ()
let cleaning: any = ()
let same = try {
    try {
        json.loads("{bad")
    } except json.JSONDecodeError as e {
        original = e
        assert(operator.is_(sys.exception(), e))
        assert(operator.is_(sys.exc_info()[2], e.__traceback__))
        assert("JSONDecodeError" in traceback.format_exc())
        try { builtins.int("bad") } except builtins.ValueError as nested {
            assert(operator.is_(nested, sys.exception()))
            assert(operator.is_(nested.__context__, e))
        }
        assert(operator.is_(sys.exception(), e))
        raise builtins.RuntimeError("bad batch")
    } finally {
        cleaning = sys.exception()
    }
} except builtins.RuntimeError as outer {
    operator.is_(outer, cleaning) && operator.is_(outer.__context__, original)
}
(same, sys.exception())
"#),
        "(true, ())"
    );
}

#[test]
fn uncaught_python_errors_keep_tracebacks_through_u_protected_blocks() {
    for body in [
        "try { p.fails() } finally { () }",
        "with p.Watching() { p.fails() }",
        "try { p.fails() } except { raise }",
    ] {
        let message = execute(&format!("use interop_probe as p\n{body}")).unwrap_err();
        assert!(
            message.contains("Traceback (most recent call last)"),
            "{message}"
        );
        assert!(message.contains("in fails"), "{message}");
    }
}

#[test]
fn bare_raise_restores_the_original_traceback_without_rendering_again() {
    assert_eq!(
        run(r#"
use builtins
use operator
use interop_probe as p
let issue = p.CountingError()
let renders = 0
let saved: any = ()
let cleaned = false
let result = try {
    try { p.raise_error(issue) } except builtins.Exception as inner {
        renders = inner.renders
        saved = inner.__traceback__
        raise
    } finally {
        try { p.fails() } except builtins.ValueError { cleaned = true }
    }
} except p.CountingError as outer {
    (operator.is_(outer, issue), operator.is_(outer.__traceback__, saved), outer.renders == renders)
}
(result, cleaned)
"#),
        "((true, true, true), true)"
    );
}

#[test]
fn native_try_cooperates_with_context_managers_callbacks_and_traceback_cleanup() {
    assert_eq!(
        run(r#"
use builtins
use operator
use interop_probe as p
let manager = p.Watching()
let same = try { with manager { p.fails() } }
    except builtins.ValueError as e { operator.is_(e, manager.seen[0]) }
let native = try { with p.Watching() { raise "native" } }
    except builtins.RuntimeError { false }
    except as message { message == "native" }
fn relay(error: any) -> any {
    try { p.raise_error(error) } except builtins.LookupError { raise }
}
let owner = p.Registration()
try { owner.fail() } except builtins.ValueError { () }
(same, native, p.checked_exception(relay), owner.expired())
"#),
        "(true, true, true, true)"
    );
}

#[test]
fn handled_exit_is_cleared_and_rethrown_exit_retains_the_original_code() {
    assert_eq!(
        run(r#"
use builtins
use sys
try { sys.exit(31) }
except builtins.Exception { 0 }
except builtins.SystemExit as e { e.code }
"#),
        "31"
    );
    assert_eq!(u_python::take_script_exit("Python SystemExit: 31"), None);
    let message = execute(
        r#"
use builtins
use sys
try {
    try { sys.exit(17) } finally {
        try { sys.exit(99) } except builtins.SystemExit { () }
    }
} except builtins.SystemExit { raise }
"#,
    )
    .unwrap_err();
    assert_eq!(u_python::take_script_exit(&message), Some(17));
    reject(
        "use sys\ntry { sys.exit(21) } finally { raise \"replacement\" }",
        "replacement",
    );
    assert_eq!(u_python::take_script_exit("Python SystemExit: 21"), None);
}

#[test]
fn unfinished_or_mismatched_exception_scopes_leave_no_failure_behind() {
    use u_runtime::foreign::ExceptionHandler;
    let backend = u_python::PythonExceptions;
    let parent = backend.enter();
    let child = backend.enter();
    let message = execute("use interop_probe as p\np.fails()").unwrap_err();
    assert!(child.finish(Some("unrelated error")).is_none());
    assert!(parent.finish(Some(&message)).is_none());
    let child = backend.enter();
    let exit = execute("use sys\nsys.exit(7)").unwrap_err();
    drop(child);
    assert_eq!(u_python::take_script_exit(&exit), None);
    assert!(backend.enter().finish(Some(&exit)).is_none());
}

#[test]
fn consecutive_embedded_runs_cannot_reuse_an_exit_signal() {
    let mut interpreter = Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_configured);
    interpreter.set_exception_handler(u_python::PythonExceptions);
    let run = |vm: &mut Interpreter, text: &str| {
        let program = u_syntax::parse("repeat.u", text).unwrap();
        vm.run(&program, "repeat.u", text)
    };
    let message = run(&mut interpreter, "use sys\nsys.exit(41)")
        .unwrap_err()
        .message;
    assert_eq!(message, "Python SystemExit: 41");
    // The first invocation deliberately leaves its script exit unconsumed.
    let second = run(&mut interpreter, r#"raise "Python SystemExit: 41""#).unwrap_err();
    assert_eq!(u_python::take_script_exit(&second.message), None);

    let pending = run(&mut interpreter, "sys.exit(19)").unwrap_err().message;
    let mut nested = Interpreter::default();
    nested.set_exception_handler(u_python::PythonExceptions);
    nested.set_foreign_module_loader(u_python::import_configured);
    let result = u_python::host::run(
        || run(&mut nested, "use sys\ntry { sys.exit(55) } except { 42 }"),
        |e| pyo3::exceptions::PyRuntimeError::new_err(e.message),
    )
    .unwrap();
    assert_eq!(result.to_string(), "42");
    assert_eq!(u_python::take_script_exit(&pending), Some(19));
}

#[test]
fn a_suppressed_context_and_finally_do_not_promote_native_failures() {
    assert_eq!(
        run(r#"
use contextlib
use builtins
use interop_probe as p
let result = try {
    with contextlib.suppress(builtins.ValueError) { p.fails() }
    try { with p.Watching() { raise "native" } } finally {
        try { p.fails() } except builtins.ValueError { () }
    }
} except builtins.Exception { "wrong" } except as message { message }
result
"#),
        "native"
    );
}

#[test]
fn imported_python_annotations_check_arguments_results_and_container_elements() {
    assert_eq!(
        run(r#"
use datetime as dt
use datetime.date as Date
use operator
fn identity(value: dt.date) -> Date: value
fn sequence(values: [Date]) -> [dt.date]: values
let stamp = dt.datetime(2020, 2, 3)
operator.is_(sequence([identity(stamp)])[0], stamp)
"#),
        "true"
    );
    reject(
        "use datetime as dt\nfn f(value: dt.datetime) -> any: value\nf(dt.date(2020,1,1))",
        "expected dt.datetime",
    );
    reject(
        "use datetime as dt\nfn f(value: any) -> dt.date: value\nf(dt.time(12))",
        "expected dt.date",
    );
    reject(
        "use datetime as dt\nfn f(values: [dt.time]) -> any: values\nf([dt.date(2020,1,1)])",
        "expected dt.time",
    );
    reject(
        "use datetime as dt\nfn f(value: dt.Missing) -> any: value\nf(dt.time())",
        "Python annotation member 'Missing' is unavailable",
    );
    reject(
        "use math.pi as PI\nfn f(value: PI) -> any: value\nf(PI)",
        "is not a class",
    );
}

#[test]
fn imported_native_class_boundaries_keep_unboxed_values_unchanged() {
    assert_eq!(
        run(r#"
use builtins as b
fn values(x: b.int, data: b.list, label: b.str) -> b.tuple: (x, data, label)
values(true, [1, 2], "label")
"#),
        "(true, [1, 2], label)"
    );
    reject(
        "use builtins as b\nfn f(value: b.float) -> any: value\nf(42)",
        "expected b.float",
    );
}
