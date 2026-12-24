use std::{any::Any, cell::RefCell, rc::Rc};
use u_runtime::{
    Engine, Interpreter, RuntimeError, Value,
    foreign::{CallArgs, ForeignValue},
};

fn run(vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
    let program = u_syntax::parse("workflow.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    vm.run(&program, "workflow.u", text)
}

fn check(text: &str, expected: &str) {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let result = run(&mut vm, text).unwrap_or_else(|e| panic!("{text}\n{e}"));
        assert_eq!(result.to_string(), expected, "{engine:?} {text}");
    }
}
fn reject(text: &str, part: &str) {
    let mut vm = Interpreter::default();
    let err = run(&mut vm, text).unwrap_err();
    assert!(err.message.contains(part), "{text}\n{err} expected {part}");
}

#[test]
fn unpacking_is_atomic_and_consumes_one_extra_item_at_most() {
    check(
        r#"
let left, (right, _) = ([3],(4,5))
let (letter, _) = "🍏!"
let (a,b) = range(2)
let pairs = {"alpha":1, "beta":2}
let result = []
for key, val in pairs { result.push((key,val)) }
(left[0], right, letter, a, b, result)
"#,
        "(3, 4, 🍏, 0, 1, [(alpha, 1), (beta, 2)])",
    );
    let mut vm = Interpreter::default();
    run(&mut vm, "let stream = range(1000000000)").unwrap();
    let error = run(&mut vm, "let a, (b,c) = (1, stream)").unwrap_err();
    assert!(error.message.contains("too many values"));
    assert!(run(&mut vm, "a").is_err());
    assert!(run(&mut vm, "b").is_err());
    assert_eq!(
        run(&mut vm, "stream.next()").unwrap().to_string(),
        "Some(3)"
    );
    reject("let (a,b) = [0]", "expected 2 values");
    reject("const (a,b) = (1,2); a=2", "constant");
    reject("let a,b = 2", "iterable");
}

#[test]
fn each_comprehension_step_has_its_own_capture_and_short_circuits_filters() {
    check(
        r#"
let x=72
let seen=[]
fn keep(n:int)->bool { seen.push(n); true }
let batch = [x*y for x in range(4) if x%2==1 if keep(x) for y in range(x) if y>0]
let getters=[|| x for x in range(3)]
let labels=[k for (k, v) in {"ok":1,"bad":0} if v==1]
(batch, x, seen, getters[0](), getters[1](), getters[2](), labels)
"#,
        "([3, 6], 72, [1, 3], 0, 1, 2, [ok])",
    );
    reject("let a=[x for x in range(2)]; x", "unknown variable");
    reject(
        "for i in range(1) { [break for x in range(1)] }",
        "outside a loop",
    );
}

#[test]
fn loops_catch_only_their_own_transfers() {
    check(
        r#"
fn search() -> int {
    let n=0
    let counter=0
    while n<10 {
        n+=1
        if n%2==0:continue
        for j in range(4) {
            if j>1:break
            counter+=1
        }
        if n>3 { return counter }
    }
    0
}
search()
"#,
        "6",
    );
    reject("continue", "continue used outside");
    reject("break", "break used outside");
    reject(
        "fn bad() { break }; for k in range(2) { bad() }",
        "outside a loop",
    );
    reject(
        "let f=|| continue; while true {f(); break}",
        "outside a loop",
    );
}

#[test]
fn compound_updates_read_the_old_value_and_resolve_the_address_once() {
    check(
        r#"
let data=[2,3]
let events=[]
fn index()->int { events.push(1); -1 }
fn rhs()->int { events.push(2); data[1]=100; 3 }
data[index()]**=rhs()
let p=&data[-1]
(*p)+=1
(*p)*=3
(*p)/=2
(*p)-=4
(*p)%=10
(data, events)
"#,
        "([2, 8], [1, 2])",
    );
    reject("let x=9223372036854775807; x+=1", "overflow");
    reject("let x=3; x/=0", "division by zero");
    reject(
        "let a=[1,2]; fn rhs()->int {a.remove(0);1}; a[-1]+=rhs()",
        "invalid",
    );
}

#[test]
fn native_sequences_support_negative_integer_offsets_without_wrapping() {
    check(
        r#"
let a=[4,5,6]
a[-2]=7
let p=&a[-1]
let old=a.remove(-3)
let d={-1:9}
(a,old,d[-1],(false,"good")[-1],"å🍏o"[-2],"å🍏o"[-3])
"#,
        "([7, 6], 4, 9, good, 🍏, å)",
    );
    for source in [
        "[][-1]",
        "(true,)[-2]",
        r#""x"[-9223372036854775808]"#,
        "let a=[1]; a[-2]=0",
    ] {
        reject(source, "out of bounds");
    }
}

#[test]
fn ranges_are_lazy_signed_and_stop_before_overflow() {
    check(
        r#"
let forward=[v for v in range(1, end:8, step:2)]
let backward=[v for v in range(5,-2,-2)]
let short=[v for v in range(end:7,step:3)]
let top=[v for v in range(9223372036854775806,9223372036854775807,2)]
let bottom=[v for v in range(-1,-9223372036854775808,-9223372036854775808)]
let empty=[v for v in range(-1)]
(forward,backward,short,top,bottom,empty)
"#,
        "([1, 3, 5, 7], [5, 3, 1, -1], [0, 3, 6], [9223372036854775806], [-1], [])",
    );
    reject("range(1,2,0)", "zero");
    reject("range(start:1)", "end");
    reject("range(1, start: 2)", "duplicate");
    reject("range(1, 2, end: 3)", "duplicate");
    reject("range(1,true)", "int");
}

#[test]
fn defaults_are_fresh_lexical_and_evaluated_only_for_missing_slots() {
    check(
        r#"
let tick=0
fn count() -> int { tick+=1; tick }
fn accumulate(n:int=4, m:int=n+count(), bag:[int]=[]) -> [int] {
    bag.push(n+m)
    bag
}
class Net {
    let width=8
    fn init(n:int=5) { self.width=n }
    fn units(x:int=self.width) -> int: x
}
let scale=7
fn weighted(x:int=scale) -> int: x
scale=10
(accumulate(),accumulate(m:1),accumulate(3),tick,Net().units(),weighted())
"#,
        "([9], [5], [8], 2, 5, 10)",
    );
    reject(r#"fn f(v:int="bad")->int:v;f()"#, "int");
    reject(
        "fn bad(x:int=if true {return 3}else:2)->int:x;bad()",
        "return",
    );
}

#[test]
fn expansion_matches_normal_binding_and_rejects_duplicate_labels() {
    check(
        r#"
fn shape(a:int,b:int,c:int=1,d:int=0)->int: a*1000+b*100+c*10+d
let opts={"d":6,"c":4}
(shape(...[1,2],...:opts),shape(...(2,),...range(3,5)),shape(5,b:6,...:{"c":9}))
"#,
        "(1246, 2340, 5690)",
    );
    reject(r#"fn f(a:int):(); f(a:1,...:{"a":2})"#, "duplicate named");
    reject(
        r#"fn f(a:int):(); f(...:{"a":1}, ...:{"a":2})"#,
        "duplicate named",
    );
    reject(
        r#"fn f(a:int):(); f(...[1],...:{"a":1})"#,
        "duplicate argument",
    );
    reject("print(...:{1:2})", "string keys");
    reject("print(...:[])", "mapping");
    reject("print(...true)", "iterable");
    reject("print(...:{}, ...[2])", "precede");
}

#[derive(Default)]
struct Manager {
    entry: Option<Value>,
    events: RefCell<Vec<String>>,
    suppress: bool,
}
impl ForeignValue for Manager {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        "manager".into()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        Err("not callable".into())
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        Err("not readable".into())
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        Err("not writable".into())
    }
    fn enter_context(&self) -> Result<Value, String> {
        self.events.borrow_mut().push("enter".into());
        Ok(self
            .entry
            .clone()
            .unwrap_or_else(|| Value::Tuple(vec![Value::Int(4), Value::Int(3)])))
    }
    fn exit_context(&self, error: Option<&str>) -> Result<bool, String> {
        self.events
            .borrow_mut()
            .push(error.unwrap_or("exit").to_string());
        Ok(self.suppress)
    }
}

#[test]
fn with_always_exits_after_entry_even_on_failed_unpack_or_control_transfer() {
    for suppress in [false, true] {
        let manager = Rc::new(Manager {
            suppress,
            ..Default::default()
        });
        let mut vm = Interpreter::default();
        let foreign = manager.clone();
        vm.set_foreign_module_loader(move |_| Ok(Value::Foreign(foreign.clone())));
        run(&mut vm, "use managed").unwrap();
        let text = r#"
fn first()->int {with managed as (x,y) {return x+y}; 0}
for i in range(3) { with managed { if i==0:continue; break } }
first()
"#;
        assert_eq!(run(&mut vm, text).unwrap().to_string(), "7");
        assert_eq!(
            *manager.events.borrow(),
            ["enter", "exit", "enter", "exit", "enter", "exit"]
        );
        for (src, message) in [
            ("with managed as (x,y,z) { 5 }", "unpack"),
            ("with managed { 1/0 }", "zero"),
        ] {
            manager.events.borrow_mut().clear();
            assert_eq!(run(&mut vm, src).is_ok(), suppress);
            assert_eq!(manager.events.borrow().len(), 2);
            assert!(manager.events.borrow()[1].contains(message));
        }
    }
}

#[test]
fn generator_opens_one_outer_source_and_pulls_nested_sources_on_demand() {
    check(
        r#"
let log: [int]=[]
fn source(n:int)->Iterator<int> { log.push(n); range(n) }
let k = 10
let g=(i * k + j for i in source(4) if i > 0 for j in source(i) if j == 0)
assert(log==[4])
k=20
let a=g.next()
assert(log==[4,1])
let b=g.next()
assert(log==[4,1,2])
k=30
let c=[v for v in g]
(a,b,c,log,g.next(),g.next())
"#,
        "(Some(20), Some(40), [90], [4, 1, 2, 3], None, None)",
    );
    check(
        r#"
fn stream(start:int)->Iterator<int>: (start+x for x in range(1000000000))
let total=0
for i in stream(10) { total+=i; if i==12:break }
total
"#,
        "33",
    );
}

#[test]
fn generator_captures_are_independent_and_snapshots_and_aliases_are_preserved() {
    check(
        r#"
let original=[1,2,3]
let g=(|| i for i in original)
original[0]=9
let closures=[f for f in g]
let stream=(i for i in range(6))
let alias=stream
(closures[0](),closures[1](),closures[2](),stream.next(),alias.next(),[i for i in stream])
"#,
        "(1, 2, 3, Some(0), Some(1), [2, 3, 4, 5])",
    );
}

#[test]
fn generator_failure_closes_the_cursor_and_reentry_never_borrows_across_calls() {
    let mut vm = Interpreter::default();
    run(&mut vm, "let g=(10 / n for n in [2,0,1])").unwrap();
    assert_eq!(run(&mut vm, "g.next()").unwrap().to_string(), "Some(5)");
    assert!(
        run(&mut vm, "g.next()")
            .unwrap_err()
            .message
            .contains("zero")
    );
    assert_eq!(run(&mut vm, "g.next()").unwrap().to_string(), "None");
    reject(
        "let g:any=(); g=(g.next() for i in range(2)); g.next()",
        "already advancing",
    );
    reject(
        "let g=(if true {return 1} for i in range(2)); g.next()",
        "outside a function",
    );
}

#[test]
fn keyed_comprehensions_preserve_first_key_order_and_last_value() {
    check(
        r#"
let calls=[]
fn key_for(i:int)->int { calls.push(i); i%2 }
fn data_for(i:int)->int { calls.push(i+10); i*i }
let result={key_for(i): data_for(i) for i in range(5) if i>0}
(result.keys(),result.values(),calls)
"#,
        "([1, 0], [9, 16], [1, 11, 2, 12, 3, 13, 4, 14])",
    );
    reject("let d={x:x for x in [0.5]}", "key");
}

#[test]
fn source_parameter_kinds_match_before_running_defaults() {
    check(
        r#"
let calls=0
fn id(n:int)->int {calls+=1; n}
fn f(a:int, /, b:int=id(a), *more:int, first:int=id(len(more)), key:str, **metadata:float) -> any {
    more.append(11)
    (a,b,more,first,key,metadata.keys(),sum(metadata.values(),0.0))
}
let one=f(2,key:"x")
let two=f(4,5,...[6,7],first:1,key:"y",a:3,bias:0.5)
(one,two,calls)
"#,
        "((2, 2, [11], 0, x, [], 0), (4, 5, [6, 7, 11], 1, y, [a, bias], 3.5), 2)",
    );
    let mut vm = Interpreter::default();
    run(&mut vm, "let runs=0; fn f(x:int=runs++,*,required:int):()").unwrap();
    assert!(
        run(&mut vm, "f()")
            .unwrap_err()
            .message
            .contains("required")
    );
    assert_eq!(run(&mut vm, "runs").unwrap().to_string(), "0");
    for (source, diagnostic) in [
        ("fn f(a:int,/):(); f(a:1)", "positional-only"),
        ("fn f(*,a:int):(); f(1)", "keyword-only"),
        ("fn f(*a:int):(); f(1,2,true)", "expected int"),
        ("fn f(**kw:int):(); f(v:false)", "expected int"),
        ("fn f(*a:int) {a.append(false)}; f()", "expected int"),
        ("fn f(**kw:int) {kw[\"next\"]=\"bad\"}; f()", "expected int"),
    ] {
        reject(source, diagnostic);
    }
}

#[test]
fn methods_constructors_callable_classes_and_interfaces_bind_full_signatures() {
    check(
        r#"
interface Scaler {fn total(*xs: int, start: int = ...) -> int}
class Model {
    let weight:int = 1
    fn init(*, weight:int) {self.weight=weight}
}
impl Scaler for Model {
    fn total(*xs:int, start:int=0) -> int: self.weight * sum(xs,start)
}
impl fn(first:int, /, *xs:int, factor:int=2, **kw:int) -> int for Model {
    factor * self.total(...xs,start:first) + sum(kw.values())
}
let model=Model(weight:3)
(model.total(2,4),model(1,2,3,factor:4,bias:1))
"#,
        "(18, 73)",
    );
    reject(
        "interface I {fn f(*,n:int)}; class A{}; impl I for A {fn f(n:int):()}",
        "incompatible signature",
    );
    reject(
        "interface I {fn f(n:int=...)}; class A{}; impl I for A {fn f(n:int):()}",
        "incompatible signature",
    );
}

#[test]
fn variadic_source_signatures_cannot_take_scalar_shortcuts() {
    check(
        r#"
fn count(*numbers:int)->int: len(numbers)
fn keyword(*,only:int)->int: only*2
([count(4), count(4, 5), count()], keyword(only:4))
"#,
        "([1, 2, 0], 8)",
    );
    reject(
        "fn keyword(*,only:int)->int: only*2; keyword(2)",
        "keyword-only",
    );
}

#[test]
fn nested_interpolation_uses_the_current_frame_and_stops_on_control_flow() {
    check(
        r#"
fn log(name: str, xs: [float]) -> str {
    let labels = [f"{i:02} {v:.1%}" for i,v in enumerate(xs)]
    f"{{{name}}} {labels[0]} {f"{labels[1]}"}"
}
let row = {"accuracy":0.9762}
let a = f"{ row["accuracy"] = :.2%}"
let b = log("epoch", [0.5, 0.0])
let events = []
fn render() -> str {
    f"{if true { return "early" } else { "late" }} {events.push(1)}"
}
(a,b,render(),events)
"#,
        r#"( row["accuracy"] = 97.62%, {epoch} 00 50.0% 01 0.0%, early, [])"#,
    );
}

#[test]
fn membership_matches_keys_text_and_stops_consuming_after_first_hit() {
    check(
        r#"
let d = {"a": "A", "b": "B"}
let x = range(10)
let events = []
fn once(n:int) -> int { events.push(n); n }
let found = once(2) in (once(i) for i in x)
let after = x.next()
let missing = 1 not in x
(found, events, after, missing, x.next(), "a" in d, "A" in d,
    "🐱e" in "🐱é", "" in "", 1 in (2,1.0), [1,2] in [[1,2], []])
"#,
        "(true, [2, 0, 1, 2], Some(3), true, None, true, false, true, true, true, true)",
    );
    check(
        "let not=5; let ys=[not for not in [2,3] if not not in [2]]; (ys, not)",
        "([3], 5)",
    );
    check(
        "let flags = {true:1, 1:2}; (true in flags, 1 in flags, 0 in flags)",
        "(true, true, false)",
    );
    reject("1 in \"123\"", "requires a string");
    reject("1 in ()", "not iterable");
    reject("1 in 5", "not iterable");
}

#[test]
fn slice_writes_pin_the_address_and_snapshot_overlapping_sources() {
    check(
        r#"
let data=[0,1,2,3,4,5]
let order=[]
fn start()->int { order.push(1); 2 }
fn stop()->int { order.push(2); 4 }
fn stride()->int { order.push(3); 1 }
fn replacement()->[int] { order.push(4); data[1:4] }
fn address()->&[int] { order.push(0); &data }
let result=(address()[start():stop():stride()]=replacement())
let saved=data
data[::-1]=data
(data,saved,result,order)
"#,
        "([5, 4, 3, 2, 1, 1, 0], [0, 1, 1, 2, 3, 4, 5], [1, 2, 3], [0, 1, 2, 3, 4])",
    );
    check(
        r#"
let xs=[[1],[2]]
let ys=[[5],[6]]
let saved=(xs[:]=ys)
ys[0].push(7)
saved[1].push(8)
xs[:][1].push(9)
(xs,ys,saved)
"#,
        "([[5], [6]], [[5, 7], [6]], [[5], [6, 8]])",
    );
    check(
        "let a=[1,2];a[1:0]=[3];a[-1:]=[];a[99:]=[4];a[::1]=a;(a,a[::-9223372036854775808])",
        "([1, 3, 4], [4])",
    );
}

#[test]
fn failed_slice_writes_are_staged_and_do_not_overconsume_streams() {
    let mut vm = Interpreter::default();
    run(
        &mut vm,
        "let a:[int]=[1,2,3,4];let cursor=range(10);let bad:any=[7,\"bad\"]",
    )
    .unwrap();
    for (src, error) in [
        ("a[:]=bad", "int"),
        ("a[::2]=[9]", "exactly 2"),
        ("a[::-2]=cursor", "exactly 2"),
        ("a[1:1:2]=[9]", "exactly 0"),
        ("a[::0]=bad", "zero"),
        ("a[:]=8", "iterable"),
        ("a[:]+= [3]", "index must be an integer"),
        ("let p=&a[:]", "index must be an integer"),
    ] {
        let err = run(&mut vm, src).unwrap_err();
        assert!(err.message.contains(error), "{src}: {err}");
        assert_eq!(run(&mut vm, "a").unwrap().to_string(), "[1, 2, 3, 4]");
    }
    assert_eq!(
        run(&mut vm, "cursor.next()").unwrap().to_string(),
        "Some(3)"
    );
    let err = run(
        &mut vm,
        "fn replace(i:int)->int { if i==1: a.clear(); i }; a[:]=(replace(i) for i in range(2))",
    )
    .unwrap_err();
    assert!(err.message.contains("invalidated"), "{err}");
    assert_eq!(run(&mut vm, "a").unwrap().to_string(), "[]");
}

#[test]
fn slice_slot_references_keep_identity_across_equal_length_writes() {
    let mut vm = Interpreter::default();
    run(
        &mut vm,
        "let a=[1,2,3,4];let keep=&a[0];let later=&a[2];a[::2]=[10,30]",
    )
    .unwrap();
    assert_eq!(
        run(&mut vm, "(*keep,*later)").unwrap().to_string(),
        "(10, 30)"
    );
    run(&mut vm, "a[1:2]=[5,6,7]").unwrap();
    assert_eq!(run(&mut vm, "*keep").unwrap().to_string(), "10");
    assert!(
        run(&mut vm, "*later")
            .unwrap_err()
            .message
            .contains("invalidated")
    );
    run(&mut vm, "fn edit()->[int] { a.reverse(); [1,2] }").unwrap();
    assert!(
        run(&mut vm, "a[1:3]=edit()")
            .unwrap_err()
            .message
            .contains("invalidated")
    );
    assert_eq!(
        run(&mut vm, "a").unwrap().to_string(),
        "[4, 30, 7, 6, 5, 10]"
    );
}

#[test]
fn rest_patterns_keep_fixed_ends_and_copy_only_value_semantic_data() {
    check(
        r#"
let (leading,...middle,trailing)=([1],[2],[3],[4])
let source=[[10],[20],[30],[40]]
let (first,...rows,last)=source
rows[0][0]=99
let (a,...empty,b)=(1,2)
let (...all,)=range(3)
let (...none,)=[]
let (...prefix,tail)="α🐈β"
let (ch,...suffix)="xyz"
let anchor=4
let (...refs,)=(&anchor,&anchor)
let link=refs[1]
*link=8
(leading,middle,trailing,first,rows,last,source[1],a,empty,b,all,none,prefix,tail,ch,suffix,*refs[0],anchor)
"#,
        "([1], [[2], [3]], [4], [10], [[99], [30]], [40], [20], 1, [], 2, [0, 1, 2], [], [α, 🐈], β, x, [y, z], 8, 8)",
    );
    check(
        r#"
let ((a,...inner,z),...outer,(...start,end))=([1,2,3,4],5,6,[7,8,9])
let ((key,value),...pairs)={"a":1,"b":2,"c":3}
const (x,...ys)=range(3)
ys.push(7)
(a,inner,z,outer,start,end,key,value,pairs,x,ys)
"#,
        "(1, [2, 3], 4, [5, 6], [7, 8], 9, a, 1, [(b, 2), (c, 3)], 0, [1, 2, 7])",
    );
    reject("const (x,...xs)=range(3); xs=[]", "constant");
}

#[test]
fn rest_patterns_in_loops_comprehensions_and_generators_keep_row_identity() {
    check(
        r#"
let records=[[1,2,3],[4,5],[6,7,8,9]]
let kept=[]
for (x,...xs,y) in records { kept.push(|| (x,xs,y)) }
let initials=[p for (p,..._) in records]
let sums={x:sum(xs) for (x,...xs) in records}
let pairs=collect(((x,y) for (x,..._,y) in records))
let labels=[i+k for (i,..._,k) in [[1,2],[3,4,5],[6,7,8,9]]]
(kept[0](),kept[1](),kept[2](),initials,sums[1],sums[4],pairs,labels)
"#,
        "((1, [2], 3), (4, [], 5), (6, [7, 8], 9), [1, 4, 6], 5, 5, [(1, 3), (4, 5), (6, 9)], [3, 8, 15])",
    );
}

#[test]
fn rest_unpacks_an_outer_stream_before_descending_and_publishes_atomically() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        run(&mut vm, "let rows=iter([[1],[2],[3],[4]])").unwrap();
        let error = run(&mut vm, "let ((x,y),...batch,last)=rows").unwrap_err();
        assert!(error.message.contains("expected 2 values"));
        for name in ["x", "y", "batch", "last"] {
            assert!(run(&mut vm, name).is_err());
        }
        assert_eq!(run(&mut vm, "rows.next()").unwrap().to_string(), "None");
        let error = run(&mut vm, "let (outer,...rest,(a,...inside,b))=(0,1,[2])").unwrap_err();
        assert!(
            error
                .message
                .contains("expected at least 2 values to unpack, found 1")
        );
        for name in ["outer", "rest", "a", "inside", "b"] {
            assert!(run(&mut vm, name).is_err());
        }
        let error = run(&mut vm, "let (p,..._,q,r)=range(2)").unwrap_err();
        assert!(
            error
                .message
                .contains("expected at least 3 values to unpack, found 2")
        );
    }
}

#[test]
fn rest_cursors_drain_once_and_propagate_errors_even_when_discarded() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        for binding in ["batch", "_"] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            run(
                &mut vm,
                r#"
let seen=[]
fn visit(n:int)->int {seen.push(n); 10/(n-3)}
let stream=(visit(i) for i in range(6))
"#,
            )
            .unwrap();
            let text = format!("let (a,...{binding},b)=stream");
            let error = run(&mut vm, &text).unwrap_err();
            assert!(error.message.contains("division by zero"), "{error}");
            assert_eq!(
                run(&mut vm, "(seen,stream.next())").unwrap().to_string(),
                "([0, 1, 2, 3], None)"
            );
            for name in ["a", "batch", "b"] {
                assert!(run(&mut vm, name).is_err());
            }
        }
    }
}

#[test]
fn named_rest_limits_only_the_middle_and_discard_keeps_a_bounded_tail() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        run(&mut vm, "let stream=range(1000000000)").unwrap();
        let source = "let (first,...middle,last)=stream";
        let error = run(&mut vm, source).unwrap_err();
        assert!(error.message.contains("one million"));
        assert_eq!(error.span.offset(), source.find("...middle").unwrap());
        assert_eq!(
            run(&mut vm, "stream.next()").unwrap().to_string(),
            "Some(1000003)"
        );
        for name in ["first", "middle", "last"] {
            assert!(run(&mut vm, name).is_err());
        }
        let source = "let cursor=range(1000005); let (p,..._,y,z)=cursor; (p,y,z,cursor.next())";
        assert_eq!(
            run(&mut vm, source).unwrap().to_string(),
            "(0, 1000003, 1000004, None)"
        );
    }
}

#[test]
fn checked_rest_array_uses_the_name_span_for_element_contracts() {
    let text = "let bad:any=true; let (head,...batch,last)=range(6); batch.push(bad)";
    let file = "workflow.u";
    let ast = u_syntax::parse(file, text).unwrap();
    let checked = u_types::analyze(&ast, file, text, &[], &std::collections::HashMap::new());
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_expression_types(std::collections::HashMap::from([(
            file.into(),
            checked.expr_types.clone(),
        )]));
        let error = vm.run(&ast, file, text).unwrap_err();
        assert!(
            error.message.contains("expected int, found bool"),
            "{error}"
        );
        assert_eq!(run(&mut vm, "batch").unwrap().to_string(), "[1, 2, 3, 4]");
    }
}

#[test]
fn context_rest_copies_nested_host_arrays_and_always_exits() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let row = Rc::new(RefCell::new(vec![Value::Int(5)]));
        let manager = Rc::new(Manager {
            entry: Some(Value::Tuple(vec![Value::Array(row.clone()), Value::Int(3)])),
            ..Manager::default()
        });
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let foreign = manager.clone();
        vm.set_foreign_module_loader(move |_| Ok(Value::Foreign(foreign.clone())));
        let source = "use managed\nlet log=[]\nwith managed as (...xs,last) { xs[0][0]=8; log.push((xs,last)) }\nlog";
        assert_eq!(run(&mut vm, source).unwrap().to_string(), "[([[8]], 3)]");
        assert_eq!(row.borrow()[0].to_string(), "5");
        assert_eq!(*manager.events.borrow(), ["enter", "exit"]);
        manager.events.borrow_mut().clear();
        let error = run(&mut vm, "with managed as (x,y,...xs,z) { () }").unwrap_err();
        assert!(error.message.contains("expected at least 3"));
        let events = manager.events.borrow();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], "enter");
        assert!(events[1].contains("unpack"));
    }
}

#[test]
fn rest_rejects_a_cyclic_native_array_from_a_host_before_snapshotting() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let cycle = Rc::new(RefCell::new(Vec::new()));
        cycle.borrow_mut().push(Value::Array(cycle.clone()));
        let manager = Rc::new(Manager {
            entry: Some(Value::Array(cycle.clone())),
            ..Manager::default()
        });
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let foreign = manager.clone();
        vm.set_foreign_module_loader(move |_| Ok(Value::Foreign(foreign.clone())));
        let error = run(&mut vm, "use managed\nwith managed as (...xs,) { () }").unwrap_err();
        cycle.borrow_mut().clear();
        assert!(error.message.contains("nesting limit"), "{error}");
        let events = manager.events.borrow();
        assert_eq!(events.len(), 2);
        assert!(events[1].contains("nesting limit"));
    }
}

#[test]
fn rest_array_counts_as_a_new_value_nesting_level() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        run(
            &mut vm,
            "let data:any=0; for i in range(96) { data=[data] }",
        )
        .unwrap();
        let source = "let (...rows,)=(data for i in range(1))";
        let error = run(&mut vm, source).unwrap_err();
        assert!(error.message.contains("nesting limit"), "{error}");
        assert_eq!(error.span.offset(), source.find("...rows").unwrap());
        assert!(run(&mut vm, "rows").is_err());
    }
}

#[test]
fn comparison_chains_visit_adjacent_operands_once_and_skip_unneeded_work() {
    check(
        r#"
let seen: [int] = []
fn visit(n:int) -> int { seen.push(n); n }
fn explode() -> int { assert(false); 7 }
let inside = visit(0) <= visit(3) < visit(4) != visit(9) not in [0,1]
let outside = visit(5) < visit(1) < explode()
let other = 3
let hit = 2 < other++ == 3 <= other
let cursor = iter([1,2,3])
let skipped = 8 < 1 in cursor
let consumed = 0 < 2 in cursor
let nested = 2 in [1,2] in [[1,2],[3,4]]
let parenthesized = (1 < 2) == (2 < 3)
(inside, outside, seen, other, hit, skipped, consumed, cursor.next(), nested, parenthesized)
"#,
        "(true, false, [0, 3, 4, 9, 5, 1], 4, true, false, true, Some(3), true, true)",
    );
    check(
        r#"
let xs = [-1,0,1,2,3]
let select = [i for i in xs if 0 <= i < 3]
let count = 0
while 0 <= count < len(select) { count += 1 }
(select, count, f"{0 < count == 3}")
"#,
        "([0, 1, 2], 3, true)",
    );
}

#[test]
fn comparison_diagnostics_point_to_the_failing_pair_and_leave_earlier_effects() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let text = "let i=0; let bad:any=(); 0 <= i++ < bad < 0";
        let error = run(&mut vm, text).unwrap_err();
        let site = error.span.offset();
        assert_eq!(&text[site..site + error.span.len()], "i++ < bad");
        assert_eq!(run(&mut vm, "i").unwrap().to_string(), "1");
    }
}
