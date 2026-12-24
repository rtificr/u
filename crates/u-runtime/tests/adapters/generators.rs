//! Statement-level generators share iteration and value boundaries with the
//! existing adapters. Exercise both checked graphs and the embedding API.
use super::*;
use u_runtime::RuntimeError;

fn evaluate(vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
    let ast = u_syntax::parse("generator.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    vm.run(&ast, "generator.u", text)
}

#[test]
fn calls_bind_defaults_now_and_resume_the_body_on_each_pull() {
    check(
        r#"
let log:[int]=[]
fn mark(x:int)->int {log.append(x); x}
fn* stages(n:int=mark(1), *, limit:int=mark(n+1))->Iterator<int> {
    let start=mark(3)
    yield n
    yield mark(start+1)
    return
    yield mark(5)
}
let a=stages()
let b=stages(limit:10)
assert(log==[1,2,1])
assert(a.next()==Some(1))
assert(log==[1,2,1,3])
let alias:Iterator<int>=a
assert(alias==a && iter(a)==alias)
assert(b.next()==Some(1))
assert(alias.next()==Some(4))
assert(a.next()==None && b.next()==Some(4))
assert(b.next()==None && alias.next()==None)
assert(log==[1,2,1,3,3,4,4])
fn* empty()->Iterator<str> {}
assert(empty().next()==None)
fn* units()->Iterator<()> {yield;yield ()}
assert(len(collect(units()))==2)
"#,
    );
}

#[test]
fn delegation_is_incremental_and_preserves_cursor_progress() {
    check(
        r#"
let opens=0
fn open(xs:Iterator<int>)->Iterator<int> { opens++; xs }
fn* chain(xs:Iterator<int>)->Iterator<float> {
    yield 0
    yield from open(xs)
    yield from []
    yield from (6,7)
}
let source=range(1,6)
let cursor=chain(source)
assert(cursor.next()==Some(0.0) && opens==0)
assert(cursor.next()==Some(1.0) && opens==1)
assert(source.next()==Some(2))
assert(cursor.next()==Some(3.0))
let output:[float]=collect(cursor)
assert(output==[4.0,5.0,6.0,7.0] && opens==1)
fn* squares(n:int)->Iterator<int> {
    if n>0 {yield from squares(n-1)}
    yield n*n
}
assert(collect(squares(4))==[0,1,4,9,16])
fn* chars(text:str)->Iterator<str> {yield from text}
assert(collect(chars("a猫β"))==["a","猫","β"])
fn* pairs(d:dict<str,int>)->Iterator<(str,int)> {yield from d}
assert(collect(pairs({"a":1,"b":2}))==[("a",1),("b",2)])
"#,
    );
}

#[test]
fn nested_loops_match_and_control_transfers_keep_their_lexical_scopes() {
    check(
        r#"
enum Step { Skip, Data(int), Stop }
fn* records(events:[Step])->Iterator<(int,int)> {
    let n=0
    for event in events {
        match event {
            Skip { continue }
            Stop { yield n,-1; break }
            Data(start) {
                let j=0
                while j<5 {
                    j++
                    if j==2 {continue}
                    if j==4 {break}
                    yield n,start+j
                }
            }
        }
        n++
    }
    yield n,99
}
let rows=records([Skip,Data(10),Data(20),Stop,Data(30)])
assert(collect(rows)==[(0,11),(0,13),(1,21),(1,23),(2,-1),(2,99)])
fn* by_slot()->Iterator<int> {
    let i=0
    while i<4 {
        i++
        for (k,x) in enumerate([10,20,30]) {
            let delta=if k==0 {continue} else:k
            yield x+delta+i
            if i==2 {return}
            break
        }
    }
}
assert(collect(by_slot())==[22,23])
"#,
    );
}

#[test]
fn each_suspend_preserves_identity_and_detaches_value_collections() {
    check(
        r#"
fn* refs()->Iterator<&int> {
    for i in range(3) {
        let x=i
        yield &x
        yield &x
    }
}
let slots=collect(refs())
let q=slots[1]
*q=10
assert(*slots[0]==10 && *slots[2]==1 && *slots[5]==2)
fn* closures()->Iterator<fn()->int> {
    for i in range(3) { yield || i }
}
let saved=collect(closures())
assert(saved[0]()==0 && saved[2]()==2)
fn* snapshots()->Iterator<[int]> {
    let xs=[1]
    yield xs
    xs.append(2)
    yield xs
    xs[0]=9
    yield from [xs,xs]
}
let rows=collect(snapshots())
rows[2][0]=20
assert(rows==[[1],[1,2],[20,2],[9,2]])
"#,
    );
}

#[test]
fn methods_keep_live_receivers_generics_closures_and_nominal_identity() {
    check(
        r#"
class Layer {
    let weight:int=2
    fn* scores(start:int=self.weight)->Iterator<int> {
        yield start
        yield self.weight
    }
}
class Derived: Layer {
    fn* scores(start:int=self.weight)->Iterator<int> {
        yield 0
        yield from super.scores(start)
    }
}
let layer=Derived()
let scores=layer.scores()
layer.weight=4
assert(collect(scores)==[0,2,4])
class Rows<T> {
    let data:[T]=[]
    fn init(data:[T]) {self.data=data}
    fn* items()->Iterator<T> {yield from self.data}
}
let view=Rows([5,7])
let values:[int]=collect(view.items())
assert(values==[5,7])
class Batch {}
impl Iterable<int> for Batch {
    fn* iter()->Iterator<int> {yield 1;yield 2}
}
impl fn*() -> Iterator<int> for Batch {
    yield from self.iter()
    yield 3
}
assert(collect(Batch())==[1,2] && collect(Batch()())==[1,2,3])
fn factory(base:int)->Iterator<int> {
    fn* inner()->Iterator<int> {yield base;yield base+1}
    inner()
}
assert(collect(factory(10))==[10,11])
"#,
    );
}

#[test]
fn a_failed_yield_blames_the_value_and_closes_the_cursor_once() {
    for (value, blamed) in [("bad", "bad"), ("from [bad,3]", "[bad,3]")] {
        let text = format!(
            r#"
let count=0
fn* f(bad:any)->Iterator<int> {{yield 1;count++;yield {value};count++}}
let stream=f("wrong")
assert(stream.next()==Some(1))
stream.next()
"#
        );
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let error = evaluate(&mut vm, &text).unwrap_err();
            assert!(error.message.contains("expected int, found str"), "{error}");
            let at = error.span.offset();
            assert_eq!(&text[at..at + error.span.len()], blamed);
            assert_eq!(error.trace.len(), 2);
            assert!(error.trace[0].description.contains("created generator"));
            assert!(error.trace[1].description.contains("resumed generator"));
            assert_eq!(
                run(&mut vm, "(count,stream.next(),stream.next())").unwrap(),
                "(1, None, None)"
            );
        }
    }
}

#[test]
fn dynamic_callbacks_must_bind_positional_arguments_before_a_consumer_sees_them() {
    check(
        r#"
let effects=0
fn stamp()->int {effects++; 5}
fn bad(*, x:int)->int:x
fn extra(x:int, *, y:int)->int:x+y
fn optional(x:int, /, *, y:int=stamp())->int:x+y
fn many(*items:int, **options:int)->int:sum(items)
class Factory { fn init(*, x:int) { effects++ } }
class Mapper { fn apply(*, x:int)->int:x }
class Required {}
impl fn(x:int, *, other:int)->int for Required {x+other}
enum E { A, Data{ x:int }; fn map(e:E, x:int)->int:x }
fn* callbacks(f:any)->Iterator<fn(int)->int> {yield f; effects+=100}
fn rejected(f:any)->bool {
    let stream=callbacks(f)
    let bad=try {stream.next();false} except as e {e.contains("cannot accept 1 positional argument")}
    bad && stream.next()==None
}
assert(rejected(bad))
assert(rejected(extra))
assert(rejected(Factory))
assert(rejected(Mapper().apply))
assert(rejected(Required()))
assert(rejected(Data))
assert(rejected(range(2).next))
assert(rejected(|| 1))
let ok=collect(callbacks(optional))
assert(effects==100 && ok[0](2)==7 && effects==101)
assert(collect(callbacks(many))[0](7)==7)
assert(collect(callbacks(A.map))[0](4)==4)
"#,
    );
}

#[test]
fn protected_regions_finish_before_suspension_and_reentry_has_one_owner() {
    check(
        r#"
let hits=0
let rec:any=()
fn* safe()->Iterator<int> {
    let failed=try { rec.next(); false } except as e { e=="iterator is already advancing" } finally { hits++ }
    if failed { yield hits }
    try { return } finally { hits++ }
    yield 3
}
rec=safe()
assert(rec.next()==Some(1) && hits==1)
assert(rec.next()==None && hits==2)
fn* duplicate()->Iterator<int> {yield from rec}
rec=duplicate()
let stopped=try {rec.next();false} except {true}
assert(stopped && rec.next()==None)
"#,
    );
}

#[test]
fn generator_cycles_are_traced_across_loop_body_and_delegation() {
    let mut vm = Interpreter::default();
    let stream = evaluate(
        &mut vm,
        r#"
fn make()->Iterator<int> {
    let stream:any=()
    fn* rows()->Iterator<int> {
        for n in range(4) {
            yield n
            yield from [n+1,n+2]
        }
    }
    stream=rows()
    stream
}
make()
"#,
    )
    .unwrap();
    let Value::Iterator(cursor) = &stream else {
        panic!()
    };
    let observed = Rc::downgrade(cursor);
    let ctx = vm.callback_context();
    for n in [0, 1, 2, 1, 2] {
        vm.collect_garbage();
        let Some(Value::Int(actual)) = ctx.advance(&stream).unwrap() else {
            panic!()
        };
        assert_eq!(actual, n);
    }
    drop(stream);
    vm.collect_garbage();
    assert!(observed.upgrade().is_none());
}

#[test]
fn unchecked_embeddings_reject_invalid_suspensions_and_unsupported_engines() {
    for (source, expected) in [
        ("fn* f()->int {yield 1}", "Iterator<T>"),
        ("fn* f()->Iterator<int> {return 1}", "cannot return a value"),
        (
            "fn* f()->Iterator<int> {try {yield 1} finally {}}",
            "cannot yield",
        ),
        (
            "fn* f()->Iterator<int> {let x=if true {yield 1; 3} else:0}",
            "cannot yield",
        ),
        (
            "class C {fn* init()->Iterator<int> {yield 1}}",
            "constructor",
        ),
    ] {
        let mut vm = Interpreter::default();
        let error = evaluate(&mut vm, source).unwrap_err();
        assert!(error.message.contains(expected), "{source} -> {error}");
    }
    let mut vm = Interpreter::default();
    vm.set_engine(Engine::Bytecode);
    let error = run(&mut vm, "let marker=3; fn* f()->Iterator<int> {yield 1}").unwrap_err();
    assert!(error.contains("requires the interpreter"), "{error}");
    vm.set_engine(Engine::Interpreter);
    assert!(
        run(&mut vm, "marker")
            .unwrap_err()
            .contains("unknown variable")
    );
}

#[test]
fn recursive_delegation_obeys_the_depth_limit_and_restores_the_session() {
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let error = evaluate(
            &mut vm,
            r#"
fn* recurse()->Iterator<int> {yield from recurse()}
let stream=recurse()
stream.next()
"#,
        )
        .unwrap_err();
        assert!(error.message.contains("nesting limit"), "{error}");
        assert!(!error.trace.is_empty() && error.trace.len() <= 8);
        assert_eq!(run(&mut vm, "(stream.next(), 6*7)").unwrap(), "(None, 42)");
    }
}

#[test]
fn unparsed_suspension_nesting_is_rejected_before_building_an_unbounded_plan() {
    let text = "fn* f()->Iterator<int> {yield 1}";
    let mut program = u_syntax::parse("deep.u", text).unwrap();
    let u_syntax::Stmt::Def { body, .. } = &mut program.items[0] else {
        panic!()
    };
    let u_syntax::ExprKind::GeneratorBody(items) = &mut body.kind else {
        panic!()
    };
    for _ in 0..120 {
        let block = u_syntax::Expr {
            kind: u_syntax::ExprKind::Block(std::mem::take(items)),
            span: body.span.clone(),
        };
        items.push(u_syntax::Stmt::Expr(block));
    }
    let err = Interpreter::default()
        .run(&program, "deep.u", text)
        .unwrap_err();
    assert!(err.message.contains("nesting limit"), "{err}");
}

#[test]
fn append_loops_resume_with_live_targets_bounds_and_independent_rows() {
    check(
        r#"
let items:[int]=[]
let flags:[bool]=[]
let old_len=items.len
let size=3
fn* groups()->Iterator<([int],[bool])> {
    for x in [1,2,3,4,5,6] {
        items.append(x)
        flags.push(true)
        if flags.len()>=size {
            yield items,flags
            items.clear()
            flags.clear()
        }
    }
    yield items,flags
}
let rows=groups()
let first=rows.next()
items=[99]
size=2
assert(rows.next()==Some(([4,5],[true,true])))
assert(rows.next()==Some(([6],[true])))
assert(rows.next()==None)
assert(first==Some(([1,2,3],[true,true,true])) && old_len()==3)
"#,
    );
}

#[test]
fn append_branches_bind_the_original_row_and_can_escape_or_transfer() {
    check(
        r#"
fn* saved()->Iterator<&int> {
    let seen:[int]=[]
    for i in range(1,12) {
        seen.append(i)
        if seen.len()==3 {
            yield &i
            if i==9 { break }
            seen.clear()
            continue
        }
    }
}
let slots=collect(saved())
assert(slots.len()==3)
*slots[0]=99
assert(*slots[0]==99 && *slots[1]==6 && *slots[2]==9)
fn* stream()->Iterator<int> {
    let total:[int]=[]
    for doc in range(40) {
        for value in range(73) {
            total.push(value)
            if total.len()==29 {
                yield total.len()
                total.clear()
            }
        }
    }
    yield total.len()
}
assert(sum(stream())==2920)
"#,
    );
}

#[test]
fn append_fallback_keeps_conversions_aliases_and_host_like_methods() {
    check(
        r#"
class Sink {
    let data:[int]=[]
    fn append(x:int) { self.data.push(x+10) }
    fn len()->int { self.data.len() }
    fn clear() { self.data.clear() }
}
fn* groups()->Iterator<[int]> {
    let sink=Sink()
    for x in range(4) {
        sink.append(x)
        if sink.len()==2 { yield sink.data; sink.clear() }
    }
    let twice:[int]=[]
    for x in [1,2,3,4] {
        twice.append(x)
        twice.push(7)
        if twice.len()==4 { yield twice; twice.clear() }
    }
}
assert(collect(groups())==[[10,11],[12,13],[1,7,2,7],[3,7,4,7]])
fn* widen()->Iterator<float> {
    let values:[float]=[]
    for n in [3,5] { values.append(n) }
    yield values[0]/2
    yield values[1]/2
}
assert(collect(widen())==[1.5,2.5])
"#,
    );
}
