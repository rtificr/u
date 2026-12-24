//! Streaming consumers must see exactly the pulls, copies and errors that
//! took place, including when a callback advances another cursor.
use super::{Engine, Interpreter, Rc, Value, check, run};
use std::{any::Any, cell::RefCell};
use u_runtime::foreign::{CallArgs, ForeignValue};

const ENGINES: [Engine; 2] = [Engine::Auto, Engine::Interpreter];

#[test]
fn map_opens_left_to_right_and_only_calls_the_function_for_complete_rows() {
    check(
        r#"
let opened:[int]=[]
let calls:[(int,int)]=[]
class Rows { let start=0 }
impl Iterable<int> for Rows {
    fn iter()->Iterator<int> {
        opened.append(self.start)
        range(self.start,self.start+3)
    }
}
fn score(x:int,y:int)->int { calls.append((x,y)); x+y }
let transform=map
let a=Rows()
let b=Rows()
b.start=10
let rows:Iterator<int>=transform(score,a,b,strict:true)
let alias=iter(rows)
assert(opened==[0,10] && calls.isEmpty())
assert(next(alias)==10 && calls==[(0,10)])
assert(rows.next()==Some(12) && calls==[(0,10),(1,11)])
assert(collect(rows)==[14] && alias.next()==None && len(calls)==3)
let shared=range(5)
assert(collect(map(score,shared,shared))==[1,5])
assert(shared.next()==None && len(calls)==5)
let tags=["A","BC"]
let sizes=map(len,tags)
tags.clear()
assert(collect(sizes)==[1,2])
"#,
    );
}

#[test]
fn scalar_callbacks_read_live_captures_after_every_source_pull() {
    check(
        r#"
let offset = 0
fn* updates() -> Iterator<int> {
    for i in range(4) {
        offset = 10 * i
        yield i
    }
}
let shared = range(5)
let rows = map(|x, y| x + y + offset, shared, updates(), strict: true)
assert(next(rows) == 0)
assert(next(batched(rows, 3)) == [12, 24, 36])
assert(try { next(rows); false } except as e { e.contains("shorter") })
assert(shared.next() == None)
let step = 2
let evens = filter(|v: float| v >= step, reversed([1, 2, 3, 4]))
assert(next(evens) == 4)
assert(next(evens) / 2 == 1)
step = 1
assert(collect(evens) == [2, 1])
let flags = map(|x| x < 5, range(0, 11, 2))
assert(!all_of(flags))
assert(collect(flags) == [false, false])
"#,
    );
}

#[test]
fn scalar_guard_misses_preserve_the_failing_row_and_next_unconsumed_value() {
    check(
        r#"
let scale: any = 2
let items = map(|n: int| scale * n, range(1, 7))
assert(next(items) == 2)
assert(next(items) == 4)
scale = 9223372036854775807
assert(try { next(items); false } except as e { e.contains("overflow") })
scale = 0.5
assert(next(items) == 2.0)
assert(sum(items, 0.0) == 5.5)
let keep = filter(|n| 12 / n > 1, [1, 21, 13, 0, 2, 4])
assert(next(keep) == 1)
assert(try { next(keep); false } except as e { e.contains("zero") })
assert(collect(keep) == [2, 4])
"#,
    );
}

#[test]
fn strict_map_reports_the_first_mismatch_and_retries_from_live_positions() {
    for (inputs, detail, residual) in [
        (
            "range(4),range(1),range(5)",
            "argument 2 is shorter than argument 1",
            "([2, 3], [], [1, 2, 3, 4])",
        ),
        (
            "range(1),range(4),range(5)",
            "argument 2 is longer than argument 1",
            "([], [2, 3], [1, 2, 3, 4])",
        ),
        (
            "range(3),range(4),range(1)",
            "argument 3 is shorter than arguments 1-2",
            "([2], [2, 3], [])",
        ),
        (
            "range(1),range(1),range(4)",
            "argument 3 is longer than arguments 1-2",
            "([], [], [2, 3])",
        ),
    ] {
        let mut vm = Interpreter::default();
        let setup = format!(
            r#"
let a,b,c={inputs}
let calls=0
fn add(x:int,y:int,z:int)->int {{ calls++; x+y+z }}
let rows=map(add,a,b,c,strict:true)
next(rows)
"#
        );
        assert_eq!(run(&mut vm, &setup).unwrap(), "0");
        assert_eq!(
            run(&mut vm, "next(rows,99)").unwrap_err(),
            format!("map() {detail}")
        );
        assert_eq!(run(&mut vm, "calls").unwrap(), "1");
        assert_eq!(
            run(&mut vm, "(collect(a),collect(b),collect(c))").unwrap(),
            residual
        );
    }
    let mut vm = Interpreter::default();
    run(
        &mut vm,
        "let rows=map(|x,y,z| x,range(0),range(2),range(1),strict:true)",
    )
    .unwrap();
    for i in [2, 2, 3] {
        let reason = run(&mut vm, "rows.next()").unwrap_err();
        assert!(
            reason.contains(&format!("argument {i} is longer")),
            "{reason}"
        );
    }
    assert_eq!(
        run(&mut vm, "(rows.next(),next(rows,7))").unwrap(),
        "(None, 7)"
    );
}

#[test]
fn filter_uses_explicit_truth_for_both_identity_and_callback_results() {
    check(
        r#"
let data:any=[(),false,0,0.0,"",[],{},(0,)[:0],true,-1,0.5,"猫",[0],{"x":0},(0,)]
let wanted:any=[true,-1,0.5,"猫",[0],{"x":0},(0,)]
assert(collect(filter((),data))==wanted)
fn same(x:any)->any:x
assert(collect(filter(same,data))==wanted)
let visited:[int]=[]
fn odd(x:int)->int { visited.append(x); x%2 }
let select=filter
let input=range(10)
let valid:Iterator<int>=select(odd,input)
assert(visited.isEmpty() && next(valid)==1 && visited==[0,1])
assert(next(input)==2 && next(valid)==3 && visited==[0,1,3])
let flags=filter((),[false,false,true,false])
assert(flags.next()==Some(true) && flags.next()==None)
"#,
    );
}

#[test]
fn next_evaluates_fallback_before_the_pull_and_distinguishes_unit_and_options() {
    check(
        r#"
let pull=next
let input=range(5)
let alias=input
assert(pull(input,next(alias))==1)
let error=try { next(input,raise "fallback"); "" } except as e { e }
assert(error=="fallback" && input.next()==Some(2))
let data:any=iter([(),0,false,"",None])
let fallback:any=1
assert(next(data,fallback)==())
assert(next(data,fallback)==0 && next(data,fallback)==false && next(data,fallback)=="")
assert(next(data,fallback)==None)
assert(next(data,"done")=="done" && data.next()==None)
let detail=try { pull(data); "" } except as e { e }
assert(detail=="next: iterator is exhausted")
let backup=[1]
let result=next(iter([]),backup)
result.append(2)
assert(backup==[1] && result==[1,2])
fn local()->int { fn next(x:int)->int:x+1; next(6) }
assert(local()==7)
"#,
    );
}

#[test]
fn sentinel_calls_are_lazy_fused_and_use_ordinary_equality() {
    check(
        r#"
let reads=0
fn read()->int { reads++; reads }
let open=iter
let stream:Iterator<int>=open(read,3)
assert(reads==0 && next(stream)==1 && reads==1)
assert(next(stream)==2 && stream.next()==None && reads==3)
assert(stream.next()==None && next(stream,90)==90 && reads==3)
let raw=range(3)
let values=iter(raw.next,None)
assert(next(values)==Some(0) && next(values)==Some(1) && next(values)==Some(2))
assert(values.next()==None)
let tests=0
class Token { let code=0 }
impl Eq<Token> for Token {
    fn eq(other:Token)->bool { assert(self.code==2); tests++; self.code==other.code }
}
let sentinel=Token()
sentinel.code=2
let count=0
fn take()->Token { let item=Token(); item.code=count++; item }
let tokens=iter(take,sentinel)
assert(next(tokens).code==0 && tests==1)
assert(next(tokens).code==1 && tests==2)
assert(tokens.next()==None && tokens.next()==None && tests==3 && count==3)
let identical=iter(|| sentinel,sentinel)
assert(identical.next()==None && tests==3)
"#,
    );
}

#[test]
fn nested_line_decoder_preserves_zero_and_never_reads_beyond_the_sentinel() {
    check(
        r#"
let lines=iter(["   ","  2 ","0","3","","unused"])
let reads=0
fn readline()->str { reads++; next(lines) }
let fields=map(|line:str| line.strip(),iter(readline,""))
let tokens=map(int,filter((),fields))
let batches=batched(tokens,2)
assert(reads==0)
assert(next(batches)==[2,0] && reads==3)
assert(next(batches)==[3] && reads==5)
assert(batches.next()==None && reads==5)
assert(next(lines)=="unused")
"#,
    );
}

#[test]
fn failures_consume_only_the_failed_row_and_never_select_the_fallback() {
    check(
        r#"
fn check_row(x:int)->int { if x==2 {raise "bad row"}; x }
let raw=range(1,6)
let pairs=map(check_row,raw)
assert(next(pairs)==1)
let problem=try { next(pairs,0); "" } except as e { e }
assert(problem=="bad row" && next(pairs)==3)
let selected=filter(check_row,range(1,5))
assert(next(selected)==1)
assert((try {next(selected,0); false} except as e {e=="bad row"}))
assert(collect(selected)==[3,4])
let step=0
fn source()->int { step++; check_row(step) }
let generated=iter(source,4)
assert(next(generated)==1)
assert((try {next(generated,0); false} except as e {e=="bad row"}))
assert(next(generated)==3 && generated.next()==None && step==4)
let mixed:any=iter([1,"wrong",3])
let narrow:Iterator<int>=mixed
assert(next(narrow)==1)
assert((try {next(narrow,0); false} except as e {e.contains("expected int")}))
assert(next(narrow)==3)
let broken:any=iter([1,"wrong",3])
let middle:Iterator<int>=broken
fn row(a:int,b:int,c:int)->(int,int,int):(a,b,c)
let rows=map(row,range(10,15),middle,range(20,25),strict:true)
assert(next(rows)==(10,1,20))
assert((try {next(rows); false} except as e {e.contains("expected int")}))
assert(next(rows)==(12,3,21))
"#,
    );
}

#[test]
fn callbacks_receive_value_copies_and_keep_shared_references() {
    check(
        r#"
let rows=[[1],[2]]
fn touch(row:[int])->bool { row.append(99); true }
assert(collect(filter(touch,rows))==rows)
fn extend(row:[int])->[int] { row.append(99); row }
let changed=collect(map(extend,rows))
assert(rows==[[1],[2]] && changed==[[1,99],[2,99]])
let n=0
fn keep(x:&int)->&int:x
let shared=next(map(keep,[&n]))
*shared=7
assert(n==7)
let data=[1]
let stop=[3]
fn produce()->[int] { let item=data; data[0]++; item }
let stream=iter(produce,stop)
stop[0]=1
assert(next(stream)==[1] && next(stream)==[2] && stream.next()==None)
"#,
    );
}

#[test]
fn next_uses_a_cursor_without_opening_an_iterable_and_adapters_fuse_at_eof() {
    check(
        r#"
let opens=0
class Rows {}
impl Iterable<int> for Rows {
    fn iter()->Iterator<int> { opens++; range(3) }
}
let rows:any=Rows()
let rejected=try { next(rows,99); false } except { true }
assert(rejected && opens==0)
class Cursor { let pulls=0 }
impl Iterator<int> for Cursor {
    fn next()->Option<int> {
        self.pulls++
        if self.pulls==2: None else: Some(self.pulls)
    }
}
let first=Cursor()
let mapped=map(int,first)
assert(next(mapped)==1 && next(mapped,7)==7 && mapped.next()==None)
assert(first.pulls==2 && next(first)==3)
let second=Cursor()
let selected=filter((),second)
assert(next(selected)==1 && selected.next()==None && next(selected,7)==7)
assert(second.pulls==2 && next(second)==3)
"#,
    );
}

#[test]
fn a_reentrant_pull_rejects_only_the_active_row_and_can_retry() {
    for (expression, resumed) in [
        ("map(visit,range(1,5))", "2"),
        ("filter(visit,range(1,5))", "2"),
        ("iter(supply,9)", "2"),
    ] {
        for engine in ENGINES {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let source = format!(
                r#"
let hook:any=|| ()
let count=0
fn visit(x:int)->int {{ hook(); x }}
fn supply()->int {{ count++; hook(); count }}
let current={expression}
hook=|| next(current,99)
next(current)
"#
            );
            let error = run(&mut vm, &source).unwrap_err();
            assert!(
                error.contains("iterator is already advancing"),
                "{expression}: {error}"
            );
            assert_eq!(run(&mut vm, "hook=|| (); next(current)").unwrap(), resumed);
        }
    }
    let mut vm = Interpreter::default();
    let error = run(
        &mut vm,
        r#"
class Token {}
let hook:any=|| ()
impl Eq<Token> for Token { fn eq(other:Token)->bool { hook(); false } }
let current=iter(|| Token(),Token())
hook=|| current.next()
current.next()
"#,
    )
    .unwrap_err();
    assert!(error.contains("iterator is already advancing"), "{error}");
    assert_eq!(
        run(&mut vm, "hook=|| (); current.next().isSome()").unwrap(),
        "true"
    );
}

#[test]
fn depth_limits_reject_nested_callbacks_without_stealing_a_source_item() {
    let mut vm = Interpreter::default();
    let error = run(
        &mut vm,
        r#"
let source=range(3)
let current:any=source
fn identity(x:int)->int:x
for _ in range(125) { current=map(identity,current) }
next(current)
"#,
    )
    .unwrap_err();
    assert!(error.contains("nesting limit"), "{error}");
    assert_eq!(run(&mut vm, "next(source)").unwrap(), "0");
}

#[test]
fn dynamic_invalid_calls_leave_the_input_untouched() {
    let mut vm = Interpreter::default();
    run(&mut vm, "let raw=range(4)").unwrap();
    for code in [
        "map()",
        "map(int)",
        "map((),raw)",
        "map(|| 1,raw)",
        "map(int,raw,strict:1)",
        "map(int,raw,other:true)",
        "filter(())",
        "filter(None,raw)",
        "filter(|| true,raw)",
        "filter((),raw,1)",
        "iter()",
        "iter(1,1)",
        "iter(|x| x,0)",
        "iter(raw,1,2)",
        "next()",
        "next(raw,1,2)",
        "next([1,2],42)",
    ] {
        assert!(run(&mut vm, code).is_err(), "{code}");
    }
    for (name, args, key) in [
        ("filter", "(),items:raw", "items"),
        ("iter", "raw,sentinel:1", "sentinel"),
        ("next", "raw,fallback:2", "fallback"),
        ("enumerate", "raw,offset:3", "offset"),
    ] {
        let error = run(&mut vm, &format!("{name}({args})")).unwrap_err();
        assert!(
            error.starts_with(name) && error.contains(&format!("`{key}`")),
            "{error}"
        );
    }
    assert_eq!(run(&mut vm, "next(raw)").unwrap(), "0");
}

#[test]
fn collection_keeps_live_streams_and_breaks_source_callback_and_sentinel_cycles() {
    for expression in [
        "map(|x:int| x,range(3))",
        "filter(|x:int| true,range(3))",
        "map(int,(n for n in range(3)))",
        "filter((),(n for n in range(1,4)))",
        "iter(|| 1,2)",
        "iter(fresh,stop)",
    ] {
        let mut vm = Interpreter::default();
        let text = format!(
            r#"
class Token {{ let owner:any=() }}
fn fresh()->Token: Token()
fn make()->any {{
    let stop=Token()
    let current={expression}
    stop.owner=current
    current
}}
make()
"#
        );
        let ast = u_syntax::parse("gc.u", &text).unwrap();
        let cursor = vm.run(&ast, "gc.u", &text).unwrap();
        let Value::Iterator(handle) = &cursor else {
            panic!("expected a cursor")
        };
        let weak = Rc::downgrade(handle);
        vm.collect_garbage();
        assert!(vm.callback_context().advance(&cursor).unwrap().is_some());
        drop(cursor);
        vm.collect_garbage();
        assert!(weak.upgrade().is_none(), "uncollected {expression}");
    }
}

// A decoder can lend the same native row to both pulling and calling APIs.
#[derive(Clone)]
struct Decoder(Rc<RefCell<Vec<Value>>>);

impl ForeignValue for Decoder {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        "decoder".into()
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        unreachable!()
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        unreachable!()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        let mut data = self.0.borrow_mut();
        let Value::Int(n) = &mut data[0] else {
            unreachable!()
        };
        *n += 1;
        if *n > 4 {
            return Err("unexpected decoder pull".into());
        }
        Ok(Value::Array(self.0.clone()))
    }
    fn iter(&self) -> Result<Rc<dyn ForeignValue>, String> {
        Ok(Rc::new(self.clone()))
    }
    fn next(&self) -> Result<Option<Value>, String> {
        if matches!(self.0.borrow()[0], Value::Int(2)) {
            return Ok(None);
        }
        self.call(CallArgs::default()).map(Some)
    }
}

#[test]
fn reused_native_decoder_storage_is_detached_before_the_next_callback_or_pull() {
    fn decode(code: &str) -> String {
        let mut vm = Interpreter::default();
        let host = Rc::new(Decoder(Rc::new(RefCell::new(vec![Value::Int(0)]))));
        vm.set_foreign_module_loader(move |_| Ok(Value::Foreign(host.clone())));
        run(&mut vm, &format!("use decoder; {code}")).unwrap()
    }
    // Snapshot a native sentinel before calling the supplier. Conversely
    // the fallback must be captured before an exhausting pull reuses it.
    assert_eq!(decode("let c=iter(decoder,decoder()); next(c)"), "[2]");
    assert_eq!(decode("let c=iter(decoder,[2]); next(c,decoder())"), "[1]");
    for code in [
        "(next(decoder),next(decoder))",
        "(next(range(0),decoder()),decoder())",
        "let c=map(decoder,range(2)); (next(c),next(c))",
        "let c=filter((),decoder); (next(c),next(c))",
        "let c=iter(decoder,[3]); (next(c),next(c))",
        "fn pair(a:[int],b:[int])->([int],[int]):(a,b); next(map(pair,decoder,decoder))",
        "let all=collect(map(decoder,range(2))); (all[0],all[1])",
        "let all=collect(filter((),decoder)); (all[0],all[1])",
        "let all=collect(iter(decoder,[3])); (all[0],all[1])",
    ] {
        assert_eq!(decode(code), "([1], [2])", "{code}");
    }
}
