//! Runtime and embedding contracts for dictionary lookup and mutation.
use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use u_runtime::{
    CallbackContext, Engine, Interpreter, RuntimeError, Value,
    foreign::{CallArgs, ForeignValue},
};

const ENGINES: [Engine; 2] = [Engine::Auto, Engine::Interpreter];

fn fresh(engine: Engine) -> Interpreter {
    let mut vm = Interpreter::default();
    vm.set_engine(engine);
    vm
}

fn run(vm: &mut Interpreter, source: &str) -> Result<Value, RuntimeError> {
    let ast = u_syntax::parse("query.u", source).unwrap_or_else(|e| panic!("{e}: {source}"));
    vm.run(&ast, "query.u", source)
}

fn checked(vm: &mut Interpreter, source: &str) -> Result<Value, RuntimeError> {
    let file = "get.u";
    let ast = u_syntax::parse(file, source).unwrap_or_else(|e| panic!("{e}: {source}"));
    let analysis = u_types::analyze(&ast, file, source, &[], &HashMap::new());
    assert!(
        analysis.errors.is_empty(),
        "{:?}\n{source}",
        analysis.errors
    );
    vm.set_expression_types(HashMap::from([(file.into(), analysis.expr_types)]));
    vm.set_argument_types(HashMap::from([(file.into(), analysis.argument_types)]));
    vm.set_call_contracts(HashMap::from([(file.into(), analysis.call_contracts)]));
    vm.run(&ast, file, source)
}

fn check(source: &str, expected: &str) {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let result = checked(&mut vm, source).unwrap_or_else(|e| panic!("{e}: {source}"));
        assert_eq!(result.to_string(), expected, "{engine:?}: {source}");
    }
}

#[test]
fn update_keeps_key_order_references_and_the_original_receiver() {
    check(
        r#"
let d:dict<str,float>={"a":1,"b":2}
let first=&d["a"]
let merge=d.update
let items=d.items
let apply:fn(dict<str,int>)->()=merge
apply({"c":3,"a":7})
merge([("b",4),("d",1),("b",8)])
assert(d.keys()==["a","b","c","d"])
assert(*first/2==3.5)
*first=13
d.update(d)
merge([[ "e", 9 ],[ "f", 10 ]])
assert(d["e"]/2==4.5)
d={}
merge(...([("g",11)],))
assert(d.isEmpty())
(*first,items())
"#,
        "(13, [(a, 13), (b, 8), (c, 3), (d, 1), (e, 9), (f, 10), (g, 11)])",
    );
    check(
        r#"
class Rows {}
impl Iterable<(str,int)> for Rows {
    fn iter()->Iterator<(str,int)>: zip(["red","blue"], range(2))
}
let ids:dict<str,int>={}
ids.update(Rows())
ids.update((label,i+5) for label,i in ids)
ids.items()
"#,
        "[(red, 5), (blue, 6)]",
    );
}

#[test]
fn setdefault_evaluates_once_before_lookup_and_copies_native_results() {
    check(
        r#"
const d:dict<str,float>={"seen":0}
let seen:[int]=[]
fn name()->str { seen.append(1); "x" }
fn fallback()->int { seen.append(2); d["x"]=9; 3 }
let ensure=d.setdefault
let typed:fn(str,int)->float=ensure
assert(ensure(name(),fallback())/2==4.5)
assert(typed("seen",5)==0)
assert(ensure(...("new",5))/2==2.5)
(seen,d.items())
"#,
        "([1, 2], [(seen, 0), (x, 9), (new, 5)])",
    );
    check(
        r#"
let d:dict<str,[int]>={}
let source=[1]
let added=d.setdefault("key",source)
let hit=d.setdefault("key",[2])
source.append(3)
added.append(4)
hit.append(5)
d["key"].append(6)
let x=7
let refs:dict<str,&int>={}
let slot=refs.setdefault("x",&x)
*slot=8
let unit:dict<str,any>={"a":()}
(source,added,hit,d["key"],x,unit.setdefault("a",1),unit.setdefault("b",false))
"#,
        "([1, 3], [1, 4], [1, 5], [1, 6], 8, (), false)",
    );
}

#[test]
fn update_buffers_all_entries_but_preserves_callback_edits_and_pull_positions() {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let text = r#"
let d:dict<str,int>={"old":3}
let stream=iter(["a","b","c"])
fn pair(name:str)->(str,any) {
    assert(!d.containsKey("a"))
    d["old"]++
    if name=="b": (name,"bad") else: (name,1)
}
let incoming=(pair(name) for name in stream)
d.update(incoming)
"#;
        let error = checked(&mut vm, text).unwrap_err();
        assert!(error.message.contains("expected int"), "{error}");
        assert_eq!(error.span.offset(), text.rfind("incoming").unwrap());
        run(
            &mut vm,
            r#"assert(d.items()==[("old",5)] && stream.next()==Some("c"))"#,
        )
        .unwrap();
        run(
            &mut vm,
            r#"let update:any=d.update; let ensure:any=d.setdefault"#,
        )
        .unwrap();
        for (call, reason) in [
            (r#"update([("ok",1),("bad",2,3)])"#, "expected 2 values"),
            (r#"update([("ok",1),[1]])"#, "expected 2 values"),
            (r#"update([("ok",1),(true,2)])"#, "expected str"),
            (r#"update([("old","bad"),("old",1)])"#, "expected int"),
            (r#"update(items:d)"#, "positional"),
            ("update()", "expects"),
            ("update(1)", "not iterable"),
            (r#"ensure("old","bad")"#, "expected int"),
            (r#"ensure("new")"#, "expects"),
            (r#"ensure("old",default:2)"#, "positional"),
        ] {
            let error = run(&mut vm, call).unwrap_err();
            assert!(error.message.contains(reason), "{call}: {error}");
        }
        run(&mut vm, r#"assert(d.items()==[("old",5)])"#).unwrap();
        // Pair iterators use the same one-extra-item bound as unpacking.
        let error = run(&mut vm, "let row=range(8); let raw={}; raw.update([row])").unwrap_err();
        assert!(error.message.contains("too many values"), "{error}");
        run(&mut vm, "assert(row.next()==Some(3) && raw.isEmpty())").unwrap();
    }
}

#[test]
fn callbacks_can_strengthen_pending_key_and_value_contracts_including_on_exhaustion() {
    for end in [1, 2] {
        for (pair, expected) in [
            (r#"("a","bad")"#, "expected int"),
            ("(1,2)", "expected str"),
        ] {
            let text = format!(
                r#"
let d:any={{}}
fn keep(i:int)->bool {{
    if i==1 {{ let typed:&dict<str,int>=&d }}
    i<{end}
}}
let rows=({pair} for i in range(2) if keep(i))
let result=try {{ d.update(rows); "" }} except as e {{ e }}
assert(result.contains("{expected}"))
d.isEmpty()
"#
            );
            check(&text, "true");
        }
    }
    check(
        r#"
let d:any={}
fn keep(i:int)->bool {
    if i==1 { let typed:&dict<str,float>=&d }
    i==0
}
d.update(("x",3) for i in range(2) if keep(i))
d["x"]/2
"#,
        "1.5",
    );
}

#[test]
fn dictionary_writes_count_the_destination_toward_the_nesting_limit() {
    check(
        r#"
let data:any=0
for i in range(96) { data=[data] }
let d:dict<int,any>={1:2}
for key in [0,1] {
    assert(try { d.setdefault(key,data); false } except as e { e.contains("nesting limit") })
}
assert(try { d.update((i,data) for i in range(1)); false } except as e { e.contains("nesting limit") })
d.items()
"#,
        "[(1, 2)]",
    );
}

#[test]
fn clear_invalidates_old_slots_even_after_reinsertion_and_retains_the_contract() {
    check(
        r#"
const d:dict<str,int>={"a":1,"b":2}
const a=[3,4]
let p=&d["a"]
let q=&a[1]
let empty:fn()->()=d.clear
empty()
d.clear()
a.clear()
a.clear()
d.update({"a":5,"b":6})
a.extend([7,8])
let bad:any="wrong"
assert(try { d.setdefault("c",bad); false } except as e { e.contains("expected int") })
assert(try { a.append(bad); false } except as e { e.contains("expected int") })
assert(try { *p; false } except as e { e.contains("invalidated") })
assert(try { *q=9; false } except as e { e.contains("invalidated") })
(d.items(),a)
"#,
        "([(a, 5), (b, 6)], [7, 8])",
    );
}

#[test]
fn missing_keys_and_stored_unit_are_distinct_without_mutating_the_dictionary() {
    check(
        r#"
let d:dict<str,()>={"ok":()}
let found=d.get("ok",99)
let absent=d.get("absent",99)
(found,absent,d.get("ok"),d.get("missing"),d.getOption("ok"),d.getOption("absent"),d.keys())
"#,
        "((), 99, (), (), Some(()), None, [ok])",
    );
    check(
        r#"
let d:dict<str,any>={"zero":0,"no":false,"empty":"","nil":()}
(d.get("zero",1),d.get("no",1),d.get("empty",1),d.get("nil",1),d.get("missing"),d.len())
"#,
        "(0, false, , (), (), 4)",
    );
    check(
        r#"
let d:dict<any,str>={true:"bool",1:"int","1":"string"}
(d.get(true,"a"),d.get(1,"a"),d.get("1","a"),d.get(false,"a"))
"#,
        "(bool, int, string, a)",
    );
}

#[test]
fn both_arguments_run_once_in_order_before_the_lookup() {
    check(
        r#"
let log=[]
let d={"x":1}
fn key()->str { log.push("key"); "x" }
fn update()->int { log.push("value"); d.insert("x",9); 12 }
fn remove()->int { log.push("remove"); d.remove("x"); 17 }
let hit=d.get(key(),update())
let miss=d.get(key(),remove())
(hit,miss,log,d.len())
"#,
        "(9, 17, [key, value, key, remove], 0)",
    );
    check(
        r#"
let d={"x":1}
let read=d.get
fn rebind()->int {d={"x":9}; 42}
let hit=d.get("x",rebind())
(hit,read("x",0),d.get("x",0))
"#,
        "(1, 1, 9)",
    );
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let source = r#"let d={"x":1}; d.get("x",10/0)"#;
        let error = checked(&mut vm, source).unwrap_err();
        assert!(error.message.contains("division by zero"));
        assert_eq!(error.span.offset(), source.find("10/0").unwrap());
    }
}

#[test]
fn values_detach_on_either_path_and_references_remain_live() {
    check(
        r#"
let d={"x":[[1]]}
let default_rows=[[2]]
let hit=d.get("x",default_rows)
let miss=d.get("missing",default_rows)
hit[0][0]=42
miss[0][0]=43
(hit,miss,d["x"],default_rows,d.containsKey("missing"))
"#,
        "([[42]], [[43]], [[1]], [[2]], false)",
    );
    check(
        r#"
let a=1
let b=2
let table={"a":&a}
let hit=table.get("a",&b)
let miss=table.get("missing",&b)
*hit=3
*miss=4
(a,b)
"#,
        "(3, 4)",
    );
}

#[test]
fn aliases_callbacks_and_spreads_use_the_same_bound_dictionary() {
    check(
        r#"
let d={"x":4}
let read=d.get
let one:fn(str)->any=read
let two:fn(str,int)->int=read
fn apply(f:fn(str,int)->int)->int: f("missing",13)
let args=("x",0)
let keys=["y"]
let values=[8]
let mixed=["y","fallback"]
(one("absent"),two("x",0),apply(read),read(...args),read(...keys),read("y",...values),read(...mixed))
"#,
        "((), 4, 13, 4, (), 8, fallback)",
    );
}

#[test]
fn key_and_arity_errors_survive_dynamic_calls_and_spreads() {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let source =
            r#"let d:dict<str,int>={"x":1}; let bad:any=true; let count=0; d.get(bad,count++)"#;
        let error = checked(&mut vm, source).unwrap_err();
        assert!(error.message.contains("expected str"), "{error}");
        assert_eq!(error.span.offset(), source.rfind("bad").unwrap());
        assert_eq!(run(&mut vm, "count").unwrap().to_string(), "1");
        run(&mut vm, "let read:any=d.get").unwrap();
        for (query, reason) in [
            ("read()", "one or two"),
            (r#"read("x",0,1)"#, "one or two"),
            (r#"read(...["x", "y", "z"])"#, "one or two"),
            (r#"read(key:"x",fallback:0)"#, "positional"),
            (r#"read("x",...:{"fallback":0})"#, "positional"),
            (r#"read(...(1,0))"#, "expected str"),
            (r#"d.getOption("x",0)"#, "expects"),
            (r#"d.update(...[d,d])"#, "expects 1"),
            (r#"d.clear(1)"#, "expects 0"),
            (r#"[1].clear(items:1)"#, "positional"),
        ] {
            let error = run(&mut vm, query).unwrap_err();
            assert!(error.message.contains(reason), "{query}: {error}");
        }
    }
}

struct Key {
    context: CallbackContext,
    update: Value,
    count: Cell<usize>,
}

impl ForeignValue for Key {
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
        "key".into()
    }
    fn primitive(&self) -> Option<Value> {
        self.count.set(self.count.get() + 1);
        self.context
            .call_value(self.update.clone(), CallArgs::default())
            .unwrap();
        Some(Value::Str("x".into()))
    }
}

#[test]
fn default_conversion_can_populate_the_key_and_host_containers_are_copied() {
    let mut vm = Interpreter::default();
    let ensure = run(&mut vm, r#"let d:dict<str,str>={}; d.setdefault"#).unwrap();
    let update = run(&mut vm, r#"fn fill() { d["k"]="live" }; fill"#).unwrap();
    let supplied = Rc::new(Key {
        context: vm.callback_context(),
        update,
        count: Cell::new(0),
    });
    let args = CallArgs::positional([Value::Str("k".into()), Value::Foreign(supplied.clone())]);
    assert_eq!(vm.call_value(ensure, args).unwrap().to_string(), "live");
    assert_eq!(supplied.count.get(), 1);
    let ensure = run(&mut vm, "let table={}; table.setdefault").unwrap();
    let data = Rc::new(RefCell::new(vec![Value::Int(3)]));
    let args = CallArgs::positional([Value::Int(1), Value::Array(data.clone())]);
    let Value::Array(returned) = vm.call_value(ensure, args).unwrap() else {
        panic!()
    };
    data.borrow_mut().clear();
    returned.borrow_mut().push(Value::Int(4));
    run(&mut vm, "assert(table[1]==[3])").unwrap();
}

// A released host value can synchronously inspect and mutate the same
// collection. A failed callback must fail the test without panicking in Drop.
struct OnRelease {
    context: CallbackContext,
    action: Value,
    succeeded: Rc<Cell<bool>>,
}

impl Drop for OnRelease {
    fn drop(&mut self) {
        let outcome = self
            .context
            .call_value(self.action.clone(), CallArgs::default());
        self.succeeded.set(outcome.is_ok());
    }
}

impl ForeignValue for OnRelease {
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
        "on release".into()
    }
}

fn on_release(vm: &mut Interpreter, body: &str) -> (Value, Rc<Cell<bool>>) {
    let action = run(vm, &format!("fn watch() {{ {body} }}; watch")).unwrap();
    let succeeded = Rc::new(Cell::new(false));
    let host = Value::Foreign(Rc::new(OnRelease {
        context: vm.callback_context(),
        action,
        succeeded: succeeded.clone(),
    }));
    (host, succeeded)
}

#[test]
fn a_discarded_default_can_reenter_after_the_existing_value_is_read() {
    let mut vm = Interpreter::default();
    let ensure = run(&mut vm, "let d:dict<int,any>={0:1}; d.setdefault").unwrap();
    let (host, succeeded) = on_release(&mut vm, "d[0]=2");
    let old = vm
        .call_value(ensure, CallArgs::positional([Value::Int(0), host]))
        .unwrap();
    assert_eq!(old.to_string(), "1");
    assert!(succeeded.get());
    run(&mut vm, "assert(d[0]==2)").unwrap();
}

#[test]
fn finalizers_see_complete_updates_and_can_refill_cleared_receivers() {
    for (setup, callback, change, expected) in [
        (
            "let d={}; d.insert",
            "assert(d[0]==3 && d[1]==4); d[2]=5",
            "d.update([(0,1),(1,4),(0,3)])",
            "assert(d.items()==[(0,3),(1,4),(2,5)])",
        ),
        (
            "let d={}; d.insert",
            "assert(d.isEmpty()); d[0]=2",
            "d.clear()",
            "assert(d[0]==2)",
        ),
        (
            "let d=[]; d.insert",
            "assert(d.isEmpty()); d.append(2)",
            "d.clear()",
            "assert(d==[2])",
        ),
    ] {
        let mut vm = Interpreter::default();
        let insert = run(&mut vm, setup).unwrap();
        let (host, succeeded) = on_release(&mut vm, callback);
        vm.call_value(insert, CallArgs::positional([Value::Int(0), host]))
            .unwrap();
        assert!(!succeeded.get());
        run(&mut vm, change).unwrap();
        assert!(succeeded.get(), "{setup}: {change}");
        run(&mut vm, expected).unwrap();
    }
}

#[test]
fn host_key_conversion_can_reenter_and_host_fallback_storage_is_detached() {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let read = run(&mut vm, r#"let d:dict<str,int>={"x":1}; d.get"#).unwrap();
        let update = run(&mut vm, r#"fn update() { d.insert("x",9) }; update"#).unwrap();
        let key = Rc::new(Key {
            context: vm.callback_context(),
            update,
            count: Cell::new(0),
        });
        let args = CallArgs::positional([Value::Foreign(key.clone()), Value::Bool(false)]);
        assert_eq!(vm.call_value(read.clone(), args).unwrap().to_string(), "9");
        assert_eq!(key.count.get(), 1);
        let raw = Rc::new(RefCell::new(vec![Value::Int(4)]));
        let args = CallArgs::positional([Value::Str("y".into()), Value::Array(raw.clone())]);
        let Value::Array(result) = vm.call_value(read.clone(), args).unwrap() else {
            panic!()
        };
        result.borrow_mut()[0] = Value::Int(42);
        assert_eq!(raw.borrow()[0].to_string(), "4");
        raw.borrow_mut().push(Value::Array(raw.clone()));
        let args = CallArgs::positional([Value::Str("y".into()), Value::Array(raw.clone())]);
        let error = vm.call_value(read, args).unwrap_err();
        raw.borrow_mut().clear();
        assert!(error.contains("nesting limit"), "{error}");
    }
}

#[test]
fn lookup_receivers_preserve_slots_while_value_bindings_are_snapshots() {
    check(
        r#"
let d:dict<str,[int]>={}
let first=[1]
let ensure=d.setdefault
let typed:fn(str,[int])->[int]=ensure
d.setdefault("A", first).append(2)
ensure("A",[]).push(3)
let add = typed("A",[]).append
add(4)
let item=&d.setdefault("A",[])[1]
d.setdefault("A",[])[0] = 7
*item=6
let found=typed("A", [])
found.append(9)
let get:fn(str,[int])->[int]=d.get
get("A",[]).append(8)
let empty:[int]=[]
get("missing",empty).append(11)
let stash=d.get("A",[])
stash.append(12)
(first,d.items(),found,empty,stash)
"#,
        "([1], [(A, [7, 6, 3, 4, 8])], [7, 6, 3, 4, 9], [], [7, 6, 3, 4, 8, 12])",
    );
}

#[test]
fn lookup_receivers_chain_through_nested_dictionaries_and_stop_at_value_boundaries() {
    check(
        r#"
let buckets:dict<str,dict<str,[int]>>={}
let keys=0
fn key()->str { keys+=1; "items" }
buckets.setdefault("train",{}).setdefault(key(),[]).append(2)
buckets.get("train").get("items").extend([3,5])
let detached=buckets.setdefault("train",{})
detached["items"].append(7)
fn copied()->[int]:buckets["train"].get("items", [0])
copied().append(9)
let original=buckets["train"]
let maybe=original.getOption("items")
match maybe { Some(items): items.append(1); None: () }
(keys,buckets["train"]["items"],detached["items"],original["items"])
"#,
        "(1, [2, 3, 5], [2, 3, 5, 7], [2, 3, 5])",
    );
}

#[test]
fn erased_lookup_methods_enforce_the_contract_on_live_entries() {
    check(
        r#"
let d:dict<str,[int]>={"row":[1]}
let ensure:any=d.setdefault
let read:any=d.get
let invalid:any="bad"
let a=try { ensure("row",[]).append(invalid); false } except as e { e.contains("expected int") }
let b=try { read("row").push(invalid); false } except as e { e.contains("expected int") }
let c=try { ensure("new",[]).append(invalid); false } except { true }
let pinned=&d["row"][0]
d.setdefault("row",[]).append(2)
d.get("row")[0]=9
(a,b,c,d.items(),*pinned)
"#,
        "(true, true, true, [(row, [9, 2]), (new, [])], 9)",
    );
}

#[test]
fn a_chained_lookup_pins_its_result_before_arguments_can_replace_it() {
    check(
        r#"
let d:dict<str,[int]>={"x":[3]}
let called=0
let read=d.get
fn replace()->int { called+=1; d["x"]=[9]; 7 }
let bound=d.setdefault("x",[]).append
let count=d["x"].len
let old=&d["x"][0]
read("x").append(replace())
bound(11)
let fallback=[5]
d.get("missing",fallback).append(12)
(*old,count(),d.items(),called,fallback)
"#,
        "(3, 3, [(x, [9])], 1, [5])",
    );
}

#[test]
fn append_and_length_select_only_linked_methods_and_keep_evaluation_order() {
    check(
        r#"
class Metrics {
    let calls = 0
    fn append(row:int) { self.calls += row }
    fn push(row:int) { self.calls += 2*row }
    fn len()->int: self.calls * 3
    fn isEmpty()->bool: self.calls == 0
}
let events:[int]=[]
let obj=Metrics()
fn measure()->Metrics { events.append(1); obj }
fn sample()->int { events.push(2); 5 }
assert(measure().isEmpty())
measure().append(sample())
measure().push(...(3,))
assert(!obj.isEmpty() && obj.len()==33)
let input:[float]=[0.0]
let lens=input.len
let add=input.append
let first=&input[0]
fn move()->int { input=[99.0]; *first=2; 7 }
input.push(move())
add(...(9,))
let bad:any="bad"
assert(try { add(bad); false } except { true })
let rows:[[int]]=[]
let token=[1]
rows.append(token)
token.append(2)
let items=&rows[0]
items.push(4)
(events,input,lens(),*first,rows,token)
"#,
        "([1, 1, 2, 1], [99], 3, 2, [[1, 4]], [1, 2])",
    );
}

#[test]
fn fresh_empty_fallback_can_address_a_typed_array_or_dictionary() {
    check(
        r#"
let d: dict<str,[int]> = {"rows":[1]}
let p = &d.get("rows", [])[0]
d.get("rows", [])[0] = 5
let keys: dict<str,dict<str,int>> = {"counts":{}}
keys.get("counts", {})["fox"] = 4
keys.get("absent", {})["owl"] = 9
(*p, keys.items())
"#,
        r#"(5, [(counts, {"fox": 4})])"#,
    );
}

#[test]
fn lookup_names_on_user_methods_keep_receiver_and_argument_order() {
    check(
        r#"
let log:[int]=[]
class Custom {
    fn get(key:str, fallback:int=1)->int { log.append(4); 10+fallback }
    fn setdefault(key:str, fallback:int)->int { log.append(5); 20+fallback }
}
let obj=Custom()
fn choose()->Custom { log.append(1); obj }
fn label()->str { log.append(2); "x" }
fn default_value()->int { log.append(3); 2 }
let a=choose().get(label())
let b=choose().get(label(),default_value())
let c=choose().setdefault(label(),default_value())
(a,b,c,log)
"#,
        "(11, 12, 22, [1, 2, 4, 1, 2, 3, 4, 1, 2, 3, 5])",
    );
}

#[test]
fn direct_setdefault_pins_the_original_receiver_and_checks_defaults_even_on_hits() {
    check(
        r#"
let d:dict<str,float>={"x":1}
let seen:[int]=[]
let old=d.items
let write=d.insert
fn key()->str { seen.append(1); d={"x":3}; "x" }
fn default_value()->int { seen.append(2); write("x",7); 2 }
let hit=d.setdefault(key(),default_value())
let ensure=d.setdefault
let miss=ensure("y",5)
let bad:any=false
let rejected=try { d.setdefault("y",bad); false } except as e { e.contains("expected float") }
(hit/2,miss/2,rejected,seen,old(),d.items())
"#,
        "(3.5, 2.5, true, [1, 2], [(x, 7)], [(x, 3), (y, 5)])",
    );
}

#[test]
fn direct_lookups_release_unused_defaults_after_reading_and_releasing_the_slot() {
    for engine in ENGINES {
        for method in ["get", "setdefault"] {
            let mut vm = fresh(engine);
            let save = run(
                &mut vm,
                "let d:dict<int,any>={0:1}; let pending:[any]=[]; pending.append",
            )
            .unwrap();
            let (host, succeeded) = on_release(&mut vm, "d[0]=2");
            vm.call_value(save, CallArgs::positional([host])).unwrap();
            assert!(!succeeded.get());
            let source = format!("let found=d.{method}(0,pending.pop()); (found,d[0])");
            assert_eq!(run(&mut vm, &source).unwrap().to_string(), "(1, 2)");
            assert!(succeeded.get());
        }
    }
}

#[test]
fn converting_a_host_key_and_default_can_register_further_dictionary_contracts() {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let lookup = run(&mut vm, "let d:dict<str,str>={}; d.setdefault").unwrap();
        let update = run(
            &mut vm,
            r#"fn update() { let nested:dict<str,str>={"x":"kept"}; d["x"]=nested["x"] }; update"#,
        )
        .unwrap();
        let hook = Rc::new(Key {
            context: vm.callback_context(),
            update,
            count: Cell::new(0),
        });
        let args =
            CallArgs::positional([Value::Foreign(hook.clone()), Value::Foreign(hook.clone())]);
        assert_eq!(vm.call_value(lookup, args).unwrap().to_string(), "kept");
        assert_eq!(hook.count.get(), 2);
    }
}
