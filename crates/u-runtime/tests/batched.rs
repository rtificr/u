//! A batch is an owned array. Input cursors and objects retain their identity.
use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use u_runtime::{
    Builtin, Engine, Interpreter, NativeIterator, Value,
    foreign::{CallArgs, ForeignValue},
};

const ENGINES: [Engine; 2] = [Engine::Auto, Engine::Interpreter];

fn run(vm: &mut Interpreter, text: &str) -> Result<Value, String> {
    let ast = u_syntax::parse("batch.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    vm.run(&ast, "batch.u", text).map_err(|e| e.message)
}

fn check(text: &str) {
    let file = "batch.u";
    let ast = u_syntax::parse(file, text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    let info = u_types::analyze(&ast, file, text, &[], &HashMap::new());
    assert!(info.errors.is_empty(), "{text}\n{:?}", info.errors);
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_expression_types(HashMap::from([(file.into(), info.expr_types.clone())]));
        vm.set_argument_types(HashMap::from([(file.into(), info.argument_types.clone())]));
        vm.set_call_contracts(HashMap::from([(file.into(), info.call_contracts.clone())]));
        vm.run(&ast, file, text)
            .unwrap_or_else(|e| panic!("{engine:?}: {text}\n{e}"));
    }
}

#[test]
fn empty_full_and_short_batches_support_native_iterables_and_call_conventions() {
    check(
        r#"
assert(collect(batched(range(0), 4, strict:true)).isEmpty())
assert(collect(batched(range(5), 2)) == [[0,1],[2,3],[4]])
assert(collect(batched(n:2, items:"aπ🍎")) == [["a","π"],["🍎"]])
assert(collect(batched((1,2,3),n:1)) == [[1],[2],[3]])
assert(collect(batched({"a":1,"b":2},2)) == [[("a",1),("b",2)]])
let group = batched
let flags = {"strict":true}
assert(collect(group(...(range(5,1,-1), 2),...:flags)) == [[5,4],[3,2]])
let fixed:fn([int],int)->Iterator<[int]>=group
assert(collect(fixed([8,7],3)) == [[8,7]])
fn apply(f:fn(str,int)->Iterator<[str]>)->[[str]]:collect(f("abc",2))
assert(apply(group) == [["a","b"],["c"]])
fn local()->int { fn batched(n:int)->int:n+1; batched(6) }
assert(local()==7)
"#,
    );
}

#[test]
fn lazy_batches_preserve_pull_counts_shared_cursors_and_early_exit() {
    check(
        r#"
let seen:[int]=[]
fn visit(i:int)->int { seen.append(i); i }
let source=(visit(i) for i in range(20))
let groups=batched(source,3,strict:true)
let alias=groups
assert(seen.isEmpty())
assert(alias.next()==Some([0,1,2]))
assert(seen==[0,1,2])
assert(source.next()==Some(3))
for batch in groups { assert(batch==[4,5,6]); break }
assert(alias.next()==Some([7,8,9]))
assert(seen==collect(range(10)))
assert(source.next()==Some(10))
"#,
    );
}

#[test]
fn ml_rows_and_nested_batches_keep_owned_values_and_live_references() {
    check(
        r#"
let predictions=[0.75,0.5,0.0,0.75,1.0]
let targets=[1.0,0.0,0.0,1.0,1.0]
let pairs=zip(predictions, targets, strict:true)
let batches:Iterator<[(float,float)]>=batched(pairs, n:2)
let losses=[sum((p-y)*(p-y) for p,y in batch) for batch in batches]
assert(losses==[0.3125,0.0625,0.0])
let data=[[1],[2],[3]]
let chunks=batched(data,2)
data[1].append(7)
let saved=collect(chunks)
assert(saved==[[[1],[2]],[[3]]])
saved[0][0].append(42)
assert(data==[[1],[2,7],[3]])
let x=1
for group in batched([&x],2) { for slot in group { *slot=9 } }
assert(x==9)
assert(collect(batched(batched(range(5),2),2))==[[[0,1],[2,3]],[[4]]])
"#,
    );
}

#[test]
fn short_tails_are_terminal_and_strict_failure_is_deferred_to_the_last_pull() {
    // This deliberately resumable source exposes any extra exhaustion probe.
    check(
        r#"
class Source { let count=0 }
impl Iterator<int> for Source {
    fn next()->Option<int> {
        self.count++
        if self.count==4: None else: Some(self.count)
    }
}
class Rows { let opened=0; let data=Source() }
impl Iterable<int> for Rows {
    fn iter()->Iterator<int> { self.opened++; self.data }
}
let input=Rows()
let groups=batched(input,2)
assert(input.opened==1 && input.data.count==0)
assert(groups.next()==Some([1,2]))
assert(groups.next()==Some([3]))
assert(groups.next()==None && groups.next()==None)
assert(input.data.count==4)
let raw=Source()
let fixed=batched(raw,2,strict:true)
assert(fixed.next()==Some([1,2]))
let detail=try { fixed.next(); "" } except as e { e }
assert(detail=="batched(): incomplete batch")
assert(fixed.next()==None && fixed.next()==None)
assert(raw.count==4)
assert(raw.next()==Some(5))
"#,
    );
}

#[test]
fn failures_close_the_batch_and_reentrant_calls_never_borrow_the_cursor_twice() {
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let error = run(
            &mut vm,
            r#"
let source=range(8)
fn stop(i:int)->int { if i==2: raise "row failed"; i }
let chunks=batched((stop(i) for i in source),4,strict:true)
chunks.next()
"#,
        )
        .unwrap_err();
        assert!(error.contains("row failed"), "{error}");
        run(
            &mut vm,
            "assert(chunks.next()==None && source.next()==Some(3))",
        )
        .unwrap();
        let error = run(
            &mut vm,
            r#"
let callback:any=|| ()
class Samples {}
impl Iterator<int> for Samples {
    fn next()->Option<int> { callback(); Some(1) }
}
let live=batched(Samples(),2)
callback=|| live.next()
live.next()
"#,
        )
        .unwrap_err();
        assert!(error.contains("already advancing"), "{error}");
        run(&mut vm, "callback=|| (); assert(live.next()==None)").unwrap();
    }
}

#[test]
fn validate_width_options_and_source_before_opening_or_pulling() {
    let mut vm = Interpreter::default();
    run(
        &mut vm,
        r#"
let opens=0
class Samples {}
impl Iterable<int> for Samples {
    fn iter()->Iterator<int> { opens++; range(8) }
}
let data=Samples()
let group:any=batched
"#,
    )
    .unwrap();
    for (text, message) in [
        ("group(data,0)", "positive"),
        ("group(data,-1)", "positive"),
        ("group(data,true)", "int"),
        ("group(data,1.0)", "int"),
        ("group(data)", "requires `n`"),
        ("group(n:2)", "requires `items`"),
        ("group(data,2,n:1)", "duplicate"),
        ("group(data,items:data,n:1)", "duplicate"),
        ("group(data,2,false)", "positionally"),
        ("group(data,1,strict:1)", "expected bool"),
        ("group(data,1,unknown:true)", "unknown named"),
        ("group(1,2)", "not iterable"),
    ] {
        let error = run(&mut vm, text).unwrap_err();
        assert!(error.contains(message), "{text}: {error}");
    }
    run(&mut vm, "assert(opens==0)").unwrap();
    if usize::BITS >= 64 {
        run(
            &mut vm,
            "assert(collect(group([1],9223372036854775807))==[[1]])",
        )
        .unwrap();
    }
}

#[test]
fn a_rooted_batch_survives_collection_but_a_cycle_through_its_source_does_not() {
    let mut vm = Interpreter::default();
    let groups = run(
        &mut vm,
        r#"
fn make()->any {
    let groups:any=()
    groups=batched((i for i in range(10)),3)
    groups
}
make()
"#,
    )
    .unwrap();
    let Value::Iterator(cursor) = &groups else {
        panic!()
    };
    let weak = Rc::downgrade(cursor);
    vm.collect_garbage();
    let first = vm.callback_context().advance(&groups).unwrap().unwrap();
    assert_eq!(first.to_string(), "[0, 1, 2]");
    drop(groups);
    vm.collect_garbage();
    assert!(weak.upgrade().is_none());
}

// Reuse the same native storage on every pull, like a decoding buffer.
#[derive(Clone)]
struct Decoder {
    buffer: Rc<RefCell<Vec<Value>>>,
    pulls: Rc<Cell<i64>>,
}

impl ForeignValue for Decoder {
    fn as_any(&self) -> &dyn Any {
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
        "decoder".into()
    }
    fn iter(&self) -> Result<Rc<dyn ForeignValue>, String> {
        Ok(Rc::new(self.clone()))
    }
    fn next(&self) -> Result<Option<Value>, String> {
        let n = self.pulls.get() + 1;
        self.pulls.set(n);
        if n == 4 {
            return Ok(None);
        }
        self.buffer.borrow_mut()[0] = Value::Int(n);
        Ok(Some(Value::Array(self.buffer.clone())))
    }
}

#[test]
fn reused_host_containers_detach_per_item_without_overreading() {
    let mut vm = Interpreter::default();
    let pulls = Rc::new(Cell::new(0));
    let source = Value::Foreign(Rc::new(Decoder {
        buffer: Rc::new(RefCell::new(vec![Value::Int(0)])),
        pulls: pulls.clone(),
    }));
    let groups = vm
        .call_value(
            Value::Builtin(Builtin::Batched),
            CallArgs::positional([source, Value::Int(2)]),
        )
        .unwrap();
    let next = || vm.callback_context().advance(&groups).unwrap();
    assert_eq!(pulls.get(), 0);
    let first = next().unwrap();
    assert_eq!(pulls.get(), 2);
    let last = next().unwrap();
    assert_eq!(first.to_string(), "[[1], [2]]");
    assert_eq!(last.to_string(), "[[3]]");
    assert!(next().is_none());
    assert_eq!(pulls.get(), 4);
}

#[test]
fn nested_arrays_charge_the_batch_container_against_the_value_depth_limit() {
    let mut vm = Interpreter::default();
    let text = "let a:any=0; for i in range(96) { a=[a] }; let b=batched((a for i in range(1)),1); b.next()";
    assert!(run(&mut vm, text).unwrap_err().contains("nesting limit"));
    run(&mut vm, "assert(b.next()==None)").unwrap();
}

#[test]
fn scalar_batches_stop_at_the_requested_item_and_resume_live_delegates() {
    check(
        r#"
let opens=0
let source=iter([1,2,3,4,5,6,7,8])
fn* values()->Iterator<int> {
    opens++
    yield from source
    opens++
    yield from range(9,12)
    opens++
    yield 12
}
let flow=values()
let rows=batched(flow,3)
assert(rows.next()==Some([1,2,3]))
assert(source.next()==Some(4) && flow.next()==Some(5))
assert(rows.next()==Some([6,7,8]) && opens==1)
assert(rows.next()==Some([9,10,11]) && opens==2)
assert(rows.next()==Some([12]) && opens==3)
assert(rows.next()==None)
let edge=range(9223372036854775805,9223372036854775807)
assert(collect(batched(edge,3))==[[9223372036854775805,9223372036854775806]])
let mixed:any=iter([1,2,3,"猫",true,(),[9],1.5])
assert(collect(batched(mixed,4))==[[1,2,3,"猫"],[true,(),[9],1.5]])
"#,
    );
}

#[test]
fn delegated_batches_preserve_widening_and_report_the_first_invalid_item() {
    check(
        r#"
fn* weights(xs:any)->Iterator<float> { yield from xs }
let nums: any = [1.0,1.0,1,1,1.0]
let rows=collect(batched(weights(nums),5))
assert(rows[0][2]/2==0.5 && rows[0][3]/2==0.5)
let raw:any=iter([1,2,3,4,5,6,"bad",8])
fn* ids()->Iterator<int> { yield from raw }
let stream=ids()
let groups=batched(stream,4,strict:true)
assert(groups.next()==Some([1,2,3,4]))
let detail=try { groups.next(); "" } except as e { e }
assert(detail.contains("expected int"))
assert(raw.next()==Some(8))
assert(groups.next()==None && stream.next()==None)
"#,
    );
}

#[test]
fn resumed_delegate_needs_depth_for_enter_step_and_narrow_before_bulk_pulls() {
    // Each enumerate costs one level. At 88 levels the batch, checked
    // cursor, resume, delegate step and conversion fit exactly in 96.
    for (levels, next) in [(88, 4), (89, 2), (90, 2), (91, 1)] {
        let mut vm = Interpreter::default();
        let mut it = run(
            &mut vm,
            r#"
let raw=iter([0,1,2,3,4,5])
fn* ids()->Iterator<int> { yield from raw }
let opened=ids()
assert(opened.next()==Some(0))
batched(opened,3)
"#,
        )
        .unwrap();
        for _ in 0..levels {
            it = Value::Iterator(Rc::new(RefCell::new(NativeIterator::Enumerate(
                Box::new(it),
                Some(0),
            ))));
        }
        let result = vm.callback_context().advance(&it);
        if levels == 88 {
            assert!(result.unwrap().is_some());
        } else {
            assert!(result.unwrap_err().contains("nesting limit"));
        }
        // An error in narrowing consumes one value, an error entering the
        // step consumes none. A successful batch consumes exactly three.
        assert_eq!(
            run(&mut vm, "raw.next()").unwrap().to_string(),
            format!("Some({next})")
        );
    }
}

struct OnCollect(Box<dyn Fn()>);

impl Drop for OnCollect {
    fn drop(&mut self) {
        (self.0)();
    }
}

impl ForeignValue for OnCollect {
    fn as_any(&self) -> &dyn Any {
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
        unreachable!()
    }
}

fn row_number(row: &Value) -> i64 {
    match row {
        Value::Int(i) => *i,
        Value::Tuple(fields) => row_number(&fields[0]),
        _ => panic!("unexpected row {row:?}"),
    }
}

// Compare the exact position and reentry behavior at the next collection.
// A one-field tuple forces the ordinary per-item path with identical ticks.
fn steal_during_batch(kind: &str, delegated: bool, offset: bool) -> (i64, bool) {
    let mut vm = Interpreter::default();
    let cycle = run(
        &mut vm,
        r#"
class Node {let link:any=(); let hook:any=()}
fn cycle(hook:any) {let node=Node(); node.link=node; node.hook=hook}
cycle
"#,
    )
    .unwrap();
    let raw = run(&mut vm, "let raw=range(5000); raw").unwrap();
    let Value::Iterator(cursor) = &raw else {
        unreachable!()
    };
    if kind != "range" {
        let rows = (0..5000)
            .map(|i| {
                if kind == "tuple" {
                    Value::Tuple(vec![Value::Int(i)])
                } else {
                    Value::Int(i)
                }
            })
            .collect::<Vec<_>>();
        *cursor.borrow_mut() = NativeIterator::Values(rows.into_iter());
    }
    let stream = if delegated {
        run(
            &mut vm,
            "fn* ids()->Iterator<any> { yield from raw }; ids()",
        )
        .unwrap()
    } else {
        raw.clone()
    };
    let batch = vm
        .call_value(
            Value::Builtin(Builtin::Batched),
            CallArgs::positional([stream.clone(), Value::Int(2800)]),
        )
        .unwrap();
    vm.collect_garbage();
    let context = vm.callback_context();
    let observed = Rc::new(Cell::new(None));
    let record = observed.clone();
    let hook = Value::Foreign(Rc::new(OnCollect(Box::new(move || {
        // An inner safepoint runs while the generator is already pulling.
        let (row, inner) = match context.advance(&stream) {
            Ok(Some(row)) => (row, false),
            Err(e) if e.contains("already advancing") => {
                (context.advance(&raw).unwrap().unwrap(), true)
            }
            other => panic!("failed alias pull: {other:?}"),
        };
        record.set(Some((row_number(&row), inner)));
    }))));
    vm.call_value(cycle, CallArgs::positional([hook])).unwrap();
    if offset {
        let empty = Value::Iterator(Rc::new(RefCell::new(NativeIterator::Range(0..0))));
        assert!(vm.callback_context().advance(&empty).unwrap().is_none());
    }
    assert_eq!(observed.get(), None);
    let Value::Array(row) = vm.callback_context().advance(&batch).unwrap().unwrap() else {
        unreachable!()
    };
    let (stolen, inner) = observed.get().expect("expected collection during batch");
    assert!((1..2800).contains(&stolen));
    assert!(
        row.borrow()
            .iter()
            .map(row_number)
            .eq((0..=2800).filter(|&i| i != stolen))
    );
    (stolen, inner)
}

#[test]
fn each_safepoint_can_advance_an_alias_without_a_borrow_or_prefetch() {
    for delegated in [false, true] {
        let mut inner = false;
        for offset in [false, true] {
            let expected = steal_during_batch("tuple", delegated, offset);
            inner |= expected.1;
            for kind in ["values", "range"] {
                assert_eq!(steal_during_batch(kind, delegated, offset), expected);
            }
        }
        assert_eq!(inner, delegated);
    }
}
