//! The untyped embedding entry point has to enforce these contracts too.
use u_runtime::{Interpreter, RuntimeError, Value};

fn execute(vm: &mut Interpreter, source: &str) -> Result<Value, RuntimeError> {
    let program = u_syntax::parse("reduce.u", source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    vm.run(&program, "reduce.u", source)
}

fn run(source: &str) {
    execute(&mut Interpreter::default(), source).unwrap_or_else(|e| panic!("{source}\n{e}"));
}

#[test]
fn collect_preserves_order_and_uses_only_remaining_values() {
    run(r#"
assert(collect("π🍎") == ["π", "🍎"])
assert(collect({"z": 1, "a": 2}) == [("z", 1), ("a", 2)])
assert(collect((1, 2, 3)) == [1, 2, 3])
let stream = enumerate(zip(["a", "b", "c"], range(9)), start: 5)
assert(stream.next() == Some((5, ("a", 0))))
assert(collect(stream) == [(6, ("b", 1)), (7, ("c", 2))])
assert(collect(stream).isEmpty())
let nested = [[1], [2]]
let saved = collect(nested)
nested[0].append(3)
assert(saved == [[1], [2]])
"#);
}

#[test]
fn numeric_consumers_use_typed_initializers_and_sequential_arithmetic() {
    run(r#"
assert(sum(range(0)) == 0)
assert(sum([], start: 2.5) == 2.5)
assert(sum((1, 2.5, 3)) == 6.5)
assert(sum(range(4), 0.5) == 6.5)
assert(sum(x * x for x in range(6) if x % 2 == 1) == 35)
assert(sum((x for x in range(3)), start: -1) == 2)
assert(min([4.0, -1.5, 2.0]) == -1.5)
assert(max(range(9, 2, -1)) == 9)
assert(min([9223372036854775807, 9223372036854775806]) == 9223372036854775806)
let aggregate = sum
assert(aggregate(...[range(3)], ...:{"start": 7}) == 10)
"#);
}

#[test]
fn sum_preserves_the_exact_integer_prefix_and_float_rounding_order() {
    use u_runtime::{Builtin, foreign::CallArgs};
    let mut vm = Interpreter::default();
    let mut sum = |items: Vec<Value>, start| {
        vm.call_value(
            Value::Builtin(Builtin::Sum),
            CallArgs::positional([Value::Tuple(items), start]),
        )
        .unwrap()
    };
    let mid = 1i64 << 53;
    for (start, expected) in [(Value::Int(mid), 2.0), (Value::Float(mid as f64), 0.0)] {
        let result = sum(
            vec![Value::Int(1), Value::Int(1), Value::Float(-(mid as f64))],
            start,
        );
        assert!(matches!(result, Value::Float(f) if f == expected));
    }
    assert!(matches!(sum(vec![], Value::Int(0)), Value::Int(0)));
    let zero = sum(vec![], Value::Float(-0.0));
    assert!(matches!(zero, Value::Float(f) if f.to_bits() == (-0.0f64).to_bits()));
    let nan = sum(
        vec![Value::Float(f64::INFINITY)],
        Value::Float(f64::NEG_INFINITY),
    );
    assert!(matches!(nan, Value::Float(f) if f.is_nan()));
    run(r#"
assert(sum(range(100000)) == 4999950000)
assert(sum(range(8,-9,-3), 0.5) == 3.5)
assert(sum(range(9223372036854775806,9223372036854775807,2)) == 9223372036854775806)
assert(sum(reversed([1,2.5,3])) == 6.5)
"#);
}

#[test]
fn failed_reductions_leave_the_alias_after_the_offending_value() {
    for (setup, call, reason, tail) in [
        (
            "let it=range(1,4)",
            "sum(it,9223372036854775806)",
            "overflow",
            "Some(3)",
        ),
        (
            "let it=range(-1,-6,-2)",
            "sum(it,-9223372036854775807)",
            "overflow",
            "Some(-5)",
        ),
        (
            "let it=reversed([3.5,1,9223372036854775807])",
            "sum(it)",
            "overflow",
            "Some(3.5)",
        ),
        (
            "let it=iter([1.0,2,true,4])",
            "sum(it)",
            "numeric elements",
            "Some(4)",
        ),
        (
            "let it=iter([true,0,false])",
            "all_of(it)",
            "condition must be bool",
            "Some(false)",
        ),
        (
            "let it=reversed([true,1,false])",
            "any_of(it)",
            "condition must be bool",
            "Some(true)",
        ),
        (
            "let it=(x for x in range(1,7) if x%2==0)",
            "sum(it,9223372036854775805)",
            "overflow",
            "Some(6)",
        ),
        (
            "let it=(x for x in [2,3,false,7,9])",
            "sum(it)",
            "numeric elements",
            "Some(7)",
        ),
        (
            "let it=(x for x in reversed([false,1,true]))",
            "all_of(it)",
            "condition must be bool",
            "Some(false)",
        ),
        (
            "let it=iter([2,true,6]); let view:Iterator<int>=it",
            "sum(view)",
            "expected int",
            "Some(6)",
        ),
    ] {
        let mut vm = Interpreter::default();
        let text = format!("{setup}; let alias=it; {call}");
        let error = execute(&mut vm, &text).unwrap_err();
        assert!(error.message.contains(reason), "{text}: {error}");
        assert_eq!(error.span.offset(), text.len() - call.len(), "{text}");
        assert_eq!(error.span.len(), call.len(), "{text}");
        assert_eq!(
            execute(&mut vm, "alias.next()").unwrap().to_string(),
            tail,
            "{text}"
        );
    }
}

#[test]
fn user_iterables_and_predicates_pull_only_as_far_as_needed() {
    run(r#"
class Samples {}
impl Iterable<int> for Samples {
    fn iter() -> Iterator<int>: range(1, 5)
}
assert(sum(Samples()) == 10)
assert(collect(Samples()) == [1, 2, 3, 4])
assert(!any_of([]) && all_of([]))
let data = iter([false, true, false])
assert(any_of(data))
assert(data.next() == Some(false))
let valid = iter([true, false, true])
assert(!all_of(valid))
assert(valid.next() == Some(true))
let visits = 0
fn sample(i: int) -> bool { visits++; i == 3 }
assert(any_of(sample(i) for i in range(1000)))
assert(visits == 4)
assert(!all_of(i < 2 for i in range(1000)))
assert(any_of([true, "unreachable"]))
assert(!all_of([false, "unreachable"]))
"#);
}

#[test]
fn lexical_shadowing_does_not_intercept_user_functions_or_aliases() {
    run(r#"
let reduce = sum
fn local() -> int {
    fn sum(a: int, b: int) -> int: a * 100 + b
    let collect = |a: int| a + 1
    sum(collect(4), reduce([2, 3]))
}
assert(local() == 505)
let apply: fn([int], float) -> float = sum
assert(apply([1, 2], 0.5) == 3.5)
"#);
}

mod reentry {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        rc::{Rc, Weak},
    };
    use u_runtime::{
        Builtin, CallbackContext, Engine, NativeIterator,
        foreign::{CallArgs, ForeignValue},
    };

    // The same host can pull an alias from reflected addition, a truth
    // test, or a finalizer. Never keep the cursor alive through its rows.
    #[derive(Clone)]
    struct Probe {
        context: CallbackContext,
        alias: Weak<RefCell<NativeIterator>>,
        on_drop: Option<Rc<Cell<Option<i64>>>>,
    }

    impl Probe {
        fn next(&self) -> Result<Value, String> {
            let alias = self.alias.upgrade().ok_or("lost alias")?;
            self.context
                .advance(&Value::Iterator(alias))?
                .ok_or_else(|| "empty alias".into())
        }
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            if let Some(record) = &self.on_drop
                && let Ok(Value::Int(n)) = self.next()
            {
                record.set(Some(n));
            }
        }
    }

    impl ForeignValue for Probe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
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
        fn display(&self) -> String {
            "probe".into()
        }
        fn binary(
            &self,
            op: u_syntax::BinaryOp,
            other: Value,
            reverse: bool,
        ) -> Result<Value, String> {
            assert_eq!(op, u_syntax::BinaryOp::Add);
            match (reverse, other, self.next()?) {
                (true, Value::Int(2), Value::Int(3)) => Ok(Value::Foreign(Rc::new(self.clone()))),
                (false, Value::Int(4), Value::Int(5)) => Ok(Value::Float(6.5)),
                (true, Value::Int(0), Value::Int(-1)) => Ok(Value::Bool(true)),
                other => panic!("unexpected addition {other:?}"),
            }
        }
        fn truthy(&self) -> Result<bool, String> {
            let Value::Bool(flag) = self.next()? else {
                panic!("expected bool")
            };
            Ok(flag)
        }
    }

    #[test]
    fn host_dispatch_sees_the_advanced_cursor_and_consumes_each_item_once() {
        use Value::{Bool, Int};
        let mut vm = Interpreter::default();
        let cursor = Rc::new(RefCell::new(NativeIterator::Range(0..0)));
        let host: Rc<dyn ForeignValue> = Rc::new(Probe {
            context: vm.callback_context(),
            alias: Rc::downgrade(&cursor),
            on_drop: None,
        });
        let probe = Value::Foreign(host.clone());
        let alias = Value::Iterator(cursor.clone());
        let context = vm.callback_context();
        let empty = vm
            .call_value(
                Value::Builtin(Builtin::Sum),
                CallArgs::positional([alias.clone(), probe.clone()]),
            )
            .unwrap();
        assert!(matches!(empty, Value::Foreign(same) if Rc::ptr_eq(&host, &same)));
        let mut reduce = |kind, items: Vec<Value>| {
            *cursor.borrow_mut() = NativeIterator::Values(items.into_iter());
            vm.call_value(Value::Builtin(kind), CallArgs::positional([alias.clone()]))
        };
        let sum = reduce(
            Builtin::Sum,
            vec![Int(2), probe.clone(), Int(3), Int(4), Int(5), Int(6)],
        );
        assert!(matches!(sum, Ok(Value::Float(12.5))));
        for (kind, stop) in [(Builtin::Any, true), (Builtin::All, false)] {
            let result = reduce(kind, vec![Bool(!stop), probe.clone(), Bool(stop), Int(10)]);
            assert!(matches!(result, Ok(Bool(flag)) if flag == stop));
            assert!(matches!(context.advance(&alias), Ok(Some(Int(10)))));
        }
        let error = reduce(Builtin::Sum, vec![probe, Int(-1), Int(7)]).unwrap_err();
        assert!(error.contains("sum addition must produce a numeric value"));
        assert!(matches!(context.advance(&alias), Ok(Some(Int(7)))));
    }

    #[test]
    fn an_unused_host_field_can_advance_the_source_and_change_a_capture_on_drop() {
        use Value::{Foreign, Int, Iterator, Tuple};
        for engine in [Engine::Auto, Engine::Interpreter] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let Iterator(source) = execute(&mut vm, "let it=range(0); it").unwrap() else {
                panic!("expected a source cursor");
            };
            let Iterator(hook) = execute(
                &mut vm,
                r#"
let factor=1
fn rescale(n:int)->int { factor=2; n }
(rescale(n) for n in it)
"#,
            )
            .unwrap() else {
                panic!("expected a hook cursor");
            };
            let stream = execute(&mut vm, "(factor*x for x,y in it)").unwrap();
            let seen = Rc::new(Cell::new(None));
            let probe = Foreign(Rc::new(Probe {
                context: vm.callback_context(),
                alias: Rc::downgrade(&hook),
                on_drop: Some(seen.clone()),
            }));
            // The mixed row must finish normally, then release its fields
            // outside both cursor borrows before attempting the next row.
            let rows = vec![
                Tuple(vec![Int(1), Int(2)]),
                Tuple(vec![Int(3), probe]),
                Int(99),
                Tuple(vec![Int(5), Int(6)]),
            ];
            *source.borrow_mut() = NativeIterator::Values(rows.into_iter());
            let total = vm
                .call_value(Value::Builtin(Builtin::Sum), CallArgs::positional([stream]))
                .unwrap();
            assert_eq!(seen.get(), Some(99), "{engine:?}");
            assert!(matches!(total, Int(14)), "{engine:?}: {total:?}");
        }
    }

    fn sum_with_finalizer(engine: Engine, expression: &str) -> (i64, i64) {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let make_cycle = execute(
            &mut vm,
            r#"
class Node {let link:any=(); let hook:any=()}
fn cycle(hook:any) {let node=Node(); node.link=node; node.hook=hook}
cycle
"#,
        )
        .unwrap();
        let Value::Iterator(source) = execute(&mut vm, "let it=range(10000); it").unwrap() else {
            panic!("expected a range");
        };
        let stream = execute(&mut vm, expression).unwrap();
        let seen = Rc::new(Cell::new(None));
        let probe = Value::Foreign(Rc::new(Probe {
            context: vm.callback_context(),
            alias: Rc::downgrade(&source),
            on_drop: Some(seen.clone()),
        }));
        vm.call_value(make_cycle, CallArgs::positional([probe]))
            .unwrap();
        assert_eq!(seen.get(), None);
        let total = vm
            .call_value(Value::Builtin(Builtin::Sum), CallArgs::positional([stream]))
            .unwrap();
        let Value::Int(total) = total else {
            panic!("expected an integer sum");
        };
        (seen.get().expect("collection during sum"), total)
    }

    #[test]
    fn a_filtered_generator_honors_inner_safepoints_before_the_first_yield() {
        let expression = "(2*x for x in it if x>=5000)";
        let (skipped, total) = sum_with_finalizer(Engine::Auto, expression);
        assert!((1..5000).contains(&skipped), "unexpected pull at {skipped}");
        assert_eq!(total, 74_995_000);
        assert_eq!(
            (skipped, total),
            sum_with_finalizer(Engine::Interpreter, expression)
        );
    }

    #[test]
    fn mixed_yields_and_rejections_trigger_collection_at_the_same_source_position() {
        let expression = "(x for x in it if x%3!=1)";
        assert_eq!(
            sum_with_finalizer(Engine::Auto, expression),
            sum_with_finalizer(Engine::Interpreter, expression)
        );
    }

    #[test]
    fn a_finalizer_can_pull_from_the_active_range_at_a_safepoint() {
        let (skipped, total) = sum_with_finalizer(Engine::Auto, "it");
        assert!(skipped > 0);
        assert_eq!(total + skipped, 49_995_000);
    }
}

#[test]
fn dynamic_inputs_fail_cleanly_without_draining_the_tail() {
    for (source, reason) in [
        ("min([])", "empty iterable"),
        ("max(iter([]))", "empty iterable"),
        ("min([true,1])", "mix"),
        ("max([1.5,\"two\"])", "mix"),
        ("sum([true])", "numeric elements"),
        ("sum([], start: [])", "start must be numeric"),
        ("sum([9223372036854775807,1])", "overflow"),
        ("sum([1],2,start:3)", "duplicate"),
        ("sum([],...:{\"bad\": 1})", "named"),
        ("sum()", "expects an iterable"),
        ("collect(1)", "iterable"),
        ("max([1],2)", "key"),
        ("any_of([0])", "condition must be bool"),
        ("all_of([1])", "condition must be bool"),
    ] {
        let error = execute(&mut Interpreter::default(), source).unwrap_err();
        assert!(error.message.contains(reason), "{source}: {error}");
    }
    let mut vm = Interpreter::default();
    let error = execute(&mut vm, "let it = iter([1,true,3]); sum(it)").unwrap_err();
    assert!(error.message.contains("numeric elements"));
    assert_eq!(
        execute(&mut vm, "it.next()").unwrap().to_string(),
        "Some(3)"
    );
}

fn checked_ordering(text: &str) {
    checked_with(text, |_| {});
}

fn checked_with(text: &str, configure: impl Fn(&mut Interpreter)) {
    use std::collections::HashMap;
    use u_runtime::Engine;
    let file = "ordering.u";
    let ast = u_syntax::parse(file, text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    for engine in [Engine::Auto, Engine::Interpreter] {
        let info = u_types::analyze(&ast, file, text, &[], &HashMap::new());
        assert!(info.errors.is_empty(), "{text}\n{:?}", info.errors);
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        configure(&mut vm);
        vm.set_expression_types(HashMap::from([(file.into(), info.expr_types)]));
        vm.set_argument_types(HashMap::from([(file.into(), info.argument_types)]));
        vm.set_call_contracts(HashMap::from([(file.into(), info.call_contracts)]));
        vm.run(&ast, file, text)
            .unwrap_or_else(|e| panic!("{engine:?}\n{text}\n{e}"));
    }
}

#[test]
fn extrema_keep_the_first_winner_and_call_the_key_in_lockstep() {
    checked_ordering(
        r#"
class Sample {
    let score = 0
    fn init(score:int) { self.score = score }
}
let first=Sample(7)
let second=Sample(7)
let training_rows=[Sample(1), first, second]
assert(max(training_rows, key: |sample: Sample| sample.score) == first)
assert(max(first, second, key: |sample: Sample| sample.score) == first)
let visits:[int]=[]
fn pull(n:int) -> int { visits.append(n); n }
fn measure(n:int, bias:int=0) -> int { visits.append(-n); n + bias }
let stream=(pull(i) for i in range(1,5))
assert(max(stream, key: measure) == 4)
assert(visits == [1,-1,2,-2,3,-3,4,-4])
let fallback:any=min(stream, default:"empty", key: measure)
assert(fallback == "empty")
assert(visits.len()==8)
assert(min("blue", "red", "cat", key:len) == "red")
assert(max("aβz") == "β")
assert(!min(true, false) && max([false, true]))
assert(min([], default:()) == ())
assert(max([[1], [2,3]], key:len) == [2,3])
assert(min([[1], [2,3]], key:max) == [1])
let tie:any=max(1,true,key:|v:any| 0)
assert(tie == 1)
"#,
    );
}

#[test]
fn extrema_preserve_aliases_callback_contracts_expansions_and_value_semantics() {
    checked_ordering(
        r#"
let largest=max
let xs=[2,3,1]
assert(largest(...xs)==3)
let pair:fn(int,int)->int=min
assert(pair(7,3)==3)
let options={"default":-1}
assert(largest(range(0),...:options)==-1)
let rows=[[1,2],[3]]
fn width(row:[int])->int { row.append(0); len(row) }
assert(largest(...[rows], ...:{"key":width}) == [1,2])
assert(rows == [[1,2],[3]])
assert(min(...rows,key:len) == [3])
let it=iter([4,3,2,1])
fn advance(n:int)->int { it.next(); n }
assert(min(it,key:advance)==2)
assert(it.next()==None)
"#,
    );
}

#[test]
fn extrema_keep_precision_nan_ties_and_original_numeric_representations() {
    use u_runtime::{Builtin, foreign::CallArgs};
    let mut vm = Interpreter::default();
    let mut pick = |kind, items: Vec<Value>| {
        vm.call_value(Value::Builtin(kind), CallArgs::positional(items))
            .unwrap()
    };
    let big = 9_007_199_254_740_993;
    let small = big as f64;
    assert!(
        matches!(pick(Builtin::Max,vec![Value::Float(small),Value::Int(big)]),Value::Int(x) if x==big)
    );
    assert!(
        matches!(pick(Builtin::Min,vec![Value::Int(big),Value::Float(small)]),Value::Float(x) if x==small)
    );
    for kind in [Builtin::Min, Builtin::Max] {
        assert!(matches!(
            pick(kind, vec![Value::Int(1), Value::Float(1.0)]),
            Value::Int(1)
        ));
        assert!(
            matches!(pick(kind,vec![Value::Float(-0.0),Value::Int(0)]),Value::Float(x) if x.is_sign_negative())
        );
        assert!(
            matches!(pick(kind,vec![Value::Float(f64::NAN),Value::Int(0)]),Value::Float(x) if x.is_nan())
        );
        assert!(matches!(
            pick(kind, vec![Value::Int(0), Value::Float(f64::NAN)]),
            Value::Int(0)
        ));
    }
    checked_ordering(
        r#"
let big=9007199254740993
let small=9007199254740992.0
let rows=[("small", small), ("big",big)]
assert(max(rows, key:|r:any| r[1])[0] == "big")
assert(max([small, big]) > small)
assert(min(big,small) < big)
assert(max(9223372036854775807,9223372036854775808.0) > 9223372036854775807)
"#,
    );
}

#[test]
fn extrema_validate_the_untyped_entry_and_leave_the_unconsumed_tail_on_errors() {
    for (source, reason) in [
        ("max()", "expects"),
        ("min(1,2,default:3)", "single iterable"),
        ("min([],key:3,default:1)", "callable"),
        ("min([],reverse:true)", "named argument"),
        ("max([1,2],key:|n:int|[n])", "key"),
        ("min(1,false)", "mix"),
        ("min([1,2],key:|n:int| if n==1:1 else:true)", "mix"),
    ] {
        let err = execute(&mut Interpreter::default(), source).unwrap_err();
        assert!(err.message.contains(reason), "{source}: {err}");
    }
    let mut vm = Interpreter::default();
    let err = execute(
        &mut vm,
        r#"
let it=iter([1,2,3])
fn fail(n:int)->int { if n==2: raise "score failed"; n }
max(it,key:fail,default:0)"#,
    )
    .unwrap_err();
    assert!(err.message.contains("score failed"), "{err}");
    assert_eq!(
        execute(&mut vm, "it.next()").unwrap().to_string(),
        "Some(3)"
    );
}

#[test]
fn sorted_caches_one_key_per_element_in_source_order_and_keeps_ties() {
    checked_ordering(
        r#"
let rows = ["red", "x", "owl", "a"]
let visits: [str] = []
fn width(word: str, extra: int = 0) -> int {
    visits.append(word)
    len(word) + extra
}
let order = sorted
assert(order(rows, key: width) == ["x", "a", "red", "owl"])
assert(visits == rows)
visits.clear()
assert(order(rows, reverse: true, key: width) == ["red", "owl", "x", "a"])
assert(visits == rows)
assert(rows == ["red", "x", "owl", "a"])
assert(order(rows, key: len) == ["x", "a", "red", "owl"])
assert(order(...[rows], ...:{"reverse": true}) == ["x", "red", "owl", "a"])
assert(sorted((x % 3 for x in range(5))) == [0, 0, 1, 1, 2])
assert(sorted([true, false, true]) == [false, true, true])
let dynamic: any = "a"
assert(sorted(["b",dynamic]) == ["a","b"])
assert(sorted("猫😺aα") == ["a", "α", "猫", "😺"])
assert(sorted([]).isEmpty())
let asc: fn([int]) -> [int] = sorted
assert(asc([7,3]) == [3,7])
"#,
    );
}

#[test]
fn sorted_reentrant_keys_see_a_snapshot_and_an_exhausted_input() {
    checked_ordering(
        r#"
let rows = [[4], [1], [2]]
fn first(row: [int]) -> int {
    rows.clear()
    row.append(99)
    sorted(row)[0]
}
assert(sorted(rows, key: first) == [[1], [2], [4]])
assert(rows.isEmpty())
let stream = iter([1,3,2])
fn descending(n: int) -> int {
    assert(stream.next() == None)
    -n
}
assert(sorted(stream, key: descending) == [3,2,1])
"#,
    );
}

#[test]
fn reversed_snapshots_nested_values_and_pulls_unicode_scalars_once() {
    checked_ordering(
        r#"
let rows = [[3], [4]]
let tail = reversed(rows)
rows[1].append(5)
rows.clear()
assert(tail.next() == Some([4]))
assert(collect(tail) == [[3]])
assert(tail.next() == None)
let back: fn(str) -> Iterator<str> = reversed
assert(collect(back("x🌈é")) == ["́", "e", "🌈", "x"])
assert(collect(reversed((1,2,3))) == [3,2,1])
assert(collect(reversed([])).isEmpty())
assert(reversed("").next() == None)
"#,
    );
}

#[test]
fn sorting_preserves_mixed_numeric_values_and_rejects_nan_before_comparing() {
    use u_runtime::{Builtin, foreign::CallArgs};
    let mut vm = Interpreter::default();
    let sort = |vm: &mut Interpreter, items| {
        vm.call_value(
            Value::Builtin(Builtin::Sorted),
            CallArgs::positional(vec![Value::Tuple(items)]),
        )
    };
    let big = 9_007_199_254_740_993;
    let Value::Array(result) = sort(
        &mut vm,
        vec![
            Value::Int(big),
            Value::Float(big as f64),
            Value::Float(-0.0),
            Value::Int(0),
            Value::Float(f64::INFINITY),
            Value::Float(f64::NEG_INFINITY),
            Value::Int(i64::MAX),
        ],
    )
    .unwrap() else {
        panic!()
    };
    assert!(matches!(&result.borrow()[..], [
        Value::Float(f64::NEG_INFINITY), Value::Float(zero), Value::Int(0), Value::Float(small),
        Value::Int(large), Value::Int(i64::MAX), Value::Float(f64::INFINITY),
    ] if zero.is_sign_negative() && *small == big as f64 && *large == big));
    let result = sort(&mut vm, vec![Value::Float(f64::NAN)]);
    assert!(result.unwrap_err().contains("NaN"));
}

#[test]
fn inferred_numeric_unions_preserve_nested_integer_shapes_and_equal_match_order() {
    checked_ordering(
        r#"
let big = 9007199254740993
let small = 9007199254740992.0
let rows = [(0, small), (1, big)]
assert(rows[0][1] < rows[1][1])
fn weight(row: any) -> any: row[1]
let order = sorted
let ranked = order(rows, key: weight, reverse: true)
assert(ranked[0][0] == 1 && ranked[0][1] == big)
let mapped = [{"k": [(0, small)]}, {"k": [(1, big)]}]
let alias = mapped
assert(alias[1]["k"][0][1] == big)
let nested = [[small], [big]]
assert(nested[1][0] == big)

# Empty arrays have multiple exact shapes. Their first matching
# alternative still determines the contract for subsequent writes.
let floats = [[1.0], [1], []]
floats[2].append(big)
assert(floats[2][0] == small)
let ints = [[1], [1.0], []]
ints[2].append(big)
assert(ints[2][0] == big)
"#,
    );
}

#[test]
fn choosing_exact_nested_shapes_does_not_probe_foreign_values() {
    use std::rc::Rc;
    use u_runtime::foreign::{CallArgs, ForeignValue};
    struct Opaque;
    impl ForeignValue for Opaque {
        fn as_any(&self) -> &dyn std::any::Any {
            self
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
        fn display(&self) -> String {
            "opaque".into()
        }
        fn primitive(&self) -> Option<Value> {
            panic!("attempted speculative host conversion")
        }
    }
    checked_with(
        r#"
use opaque
fn check_record(payload: any) {
    let rows = [(0.0, 0.0), (payload, 9007199254740993)]
    assert(rows[1][1] == 9007199254740993)
}
check_record(opaque)
"#,
        |vm| vm.set_foreign_module_loader(|_| Ok(Value::Foreign(Rc::new(Opaque)))),
    );
}

#[test]
fn dynamic_ordering_failures_remain_diagnostics_and_release_callback_state() {
    for (source, reason) in [
        ("sorted([] , key: 1)", "callable"),
        ("sorted([1], reverse: 1)", "bool"),
        ("sorted([1], true)", "one iterable"),
        ("sorted([1], wrong: true)", "named"),
        ("sorted([1, true])", "mix"),
        ("let x:any = true; sorted([1, x])", "mix"),
        ("sorted([(1,2)])", "key"),
        ("sorted([1], key: |x: int| [x])", "key"),
        ("reversed(range(5))", "array, tuple or str"),
        ("reversed({1:2})", "array, tuple or str"),
        ("reversed()", "one sequence"),
    ] {
        let err = execute(&mut Interpreter::default(), source).unwrap_err();
        assert!(err.message.contains(reason), "{source}: {err}");
    }
    let mut vm = Interpreter::default();
    let err = execute(
        &mut vm,
        r#"
let visits: [int] = []
fn fail(x: int) -> int { visits.append(x); 1 / x }
let original = [1, 0, 3]
sorted(original, key: fail)
"#,
    )
    .unwrap_err();
    assert!(err.message.contains("division by zero"), "{err}");
    execute(
        &mut vm,
        "assert(visits == [1, 0]); assert(sorted(original) == [0, 1, 3])",
    )
    .unwrap();
}

#[test]
fn projected_reductions_consume_precisely_their_input_prefix() {
    let program = r#"
let numbers=range(14, -2, -2)
let threshold=11
let found=(x<=threshold for x in numbers if x!=12)
assert(any_of(found))
assert(numbers.next()==Some(8))
threshold=2
assert(!all_of(found))
assert(collect(found)==[false,true,true])
assert(collect(numbers)==[])
let rows=iter([[0,0],[1,10],[2,20],[3,30]])
let selected=(x+y for x,y in rows if x>=1)
assert(rows.next()==Some([0,0]))
assert(sum(selected,0.5)==66.5)
assert(rows.next()==None)
assert(sum(i for i in range(9223372036854775806,9223372036854775807,5))==9223372036854775806)
assert(sum(i for i in range(-9223372036854775807,-9223372036854775808,-7))==-9223372036854775807)
assert(sum(x for x in reversed([1.0,2,3]))==6.0)
assert(sum(x for x in (1,1,-9007199254740992.0))== -9007199254740990.0)
"#;
    for engine in [u_runtime::Engine::Auto, u_runtime::Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        execute(&mut vm, program).unwrap();
    }
}

#[test]
fn failed_generator_guard_reports_the_original_row_then_closes() {
    let program = "let it=range(-3,4); let g=(24/x for x in it if x>=-1); sum(g)";
    let mut errors = Vec::new();
    for engine in [u_runtime::Engine::Auto, u_runtime::Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let error = execute(&mut vm, program).unwrap_err();
        errors.push((error.message, error.span));
        execute(
            &mut vm,
            "assert(g.next()==None); assert(collect(it)==[1,2,3])",
        )
        .unwrap();
    }
    assert!(errors[0].0.contains("zero"));
    assert_eq!(errors[0], errors[1]);
}
