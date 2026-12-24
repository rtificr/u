//! The fast path owns one already-pulled row. On a miss it must leave both
//! the destination and the collection budget available to the interpreter.
use super::*;

const FILE: &str = "append-row.u";

fn fixture(body: &str) -> (Interpreter, Option<Box<RowAssignment>>) {
    let text = format!(
        "let out:[int]=[]; let wide:[float]=[]; let flags:[bool]=[]; let k=2; for x in range(0) {{ {body} }}"
    );
    let ast = u_syntax::parse(FILE, &text).unwrap();
    let mut vm = Interpreter::default();
    vm.run(&ast, FILE, &text).unwrap();
    let Some(Stmt::Expr(expr)) = ast.items.last() else {
        panic!()
    };
    let ExprKind::For { binding, body, .. } = &expr.kind else {
        panic!()
    };
    let frame = Frame::scoped(vm.session.env.clone(), &Source::new(FILE.into(), text));
    let plan = RowAssignment::compile(&vm.session, &frame, binding, body);
    (vm, plan)
}

#[test]
fn an_append_uses_one_tick_and_leaves_pending_collections_to_the_interpreter() {
    let (vm, plan) = fixture("out.append(x*x)");
    let plan = plan.expect("primitive append");
    let session = &vm.session;
    let heap = &session.heap;
    for _ in 1..heap.quiet_ticks() {
        heap.safepoint();
    }
    assert_eq!(heap.quiet_ticks(), 1);
    {
        let _depth = session.reserve_depth(NESTING_LIMIT - 6).unwrap();
        assert!(plan.commit(session, &Value::Int(2)).is_none());
    }
    assert!(plan.commit(session, &Value::Int(i64::MAX)).is_none());
    assert_eq!(heap.quiet_ticks(), 1);
    assert!(plan.commit(session, &Value::Int(3)).is_some());
    assert_eq!(heap.quiet_ticks(), 0);
    assert!(plan.commit(session, &Value::Int(4)).is_none());
    assert_eq!(heap.quiet_ticks(), 0);
    assert_eq!(session.env.get("out").unwrap().to_string(), "[9]");
}

#[test]
fn a_rebound_array_uses_its_live_type_and_borrows() {
    let (mut vm, plan) = fixture("out.push(x)");
    let plan = plan.expect("primitive push");
    let env = vm.session.env.clone();
    let out = env.binding("out").unwrap();
    let Value::Array(wide) = env.get("wide").unwrap() else {
        panic!()
    };
    out.borrow_mut().value = Value::Array(wide.clone());
    {
        let _held = wide.borrow();
        assert!(plan.commit(&vm.session, &Value::Int(4)).is_none());
    }
    assert!(plan.commit(&vm.session, &Value::Int(4)).is_some());
    assert!(matches!(&wide.borrow()[..], [Value::Float(n)] if *n == 4.0));
    out.borrow_mut().value = env.get("flags").unwrap();
    assert!(plan.commit(&vm.session, &Value::Int(5)).is_none());
    assert_eq!(env.get("flags").unwrap().to_string(), "[]");
    vm.set_engine(Engine::Interpreter);
    assert!(plan.commit(&vm.session, &Value::Bool(false)).is_none());
    vm.set_engine(Engine::Auto);
    vm.set_expression_types(Default::default());
    assert!(plan.commit(&vm.session, &Value::Bool(false)).is_none());
}

#[test]
fn captures_shadowing_and_nontrivial_arguments_stay_interpreted() {
    for body in [
        "out.append(x+k)",
        "x.append(3)",
        "out.append(...[x])",
        "out.append(value: x)",
        "out.append([x])",
        "out.append(x); out.clear()",
    ] {
        assert!(fixture(body).1.is_none(), "{body}");
    }
}

#[test]
fn pulls_aliases_and_reentrant_operators_observe_the_right_receiver() {
    for text in [
        r#"
let out:[int]=[]
let size=out.len
fn* rows()->Iterator<int> {
    yield 2
    assert(out==[4])
    out=[9]
    yield 3
    assert(out==[9,9])
}
for x in rows() { out.append(x*x) }
assert(size()==1 && out==[9,9])
for x in out { out.push(x+1) }
assert(out==[9,9,10,10])
let flags:[bool]=[]
for i in range(4201) { flags.push(i%17==0) }
assert(flags.len()==4201 && flags[0] && flags[17] && !flags[4200])
"#,
        r#"
let out:[int]=[]
let size=out.len
let calls=0
class Twice {}
impl Add<int,int> for Twice {
    fn add(other:int)->int { calls++; out=[50]; other*2 }
}
let rows:any=[1,Twice(),3]
for x in rows { out.append(x+1) }
assert(out==[50,4] && size()==2 && calls==1)
let checked:[float]=[]
for x in range(1,4) { checked.append(x) }
assert(checked[0]/2==0.5)
"#,
        r#"
let out:[int]=[]
let k=2
class Foo { fn append(x:int){out.push(x+5)} }
let receiver:any=Foo()
for x in range(3) { receiver.append(x) }
assert(out==[5,6,7])
let values=[[1],[2]]
for out in values { out.append(3) }
assert(out==[5,6,7])
let dest=&out
for i in range(3) { dest.append(i+k) }
assert(out==[5,6,7,2,3,4])
"#,
    ] {
        let ast = u_syntax::parse(FILE, text).unwrap();
        let info = u_types::analyze(&ast, FILE, text, &[], &HashMap::new());
        assert!(info.errors.is_empty(), "{:?}", info.errors);
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            vm.set_expression_types(HashMap::from([(FILE.into(), info.expr_types.clone())]));
            vm.run(&ast, FILE, text).unwrap();
        }
    }
}

#[test]
fn failed_projection_reports_the_argument_without_replaying_or_skipping_a_row() {
    let text = r#"
let source=iter([3,4,0,10])
let out:[int]=[]
for x in source { out.append(12 / x) }
"#;
    let ast = u_syntax::parse(FILE, text).unwrap();
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let error = vm.run(&ast, FILE, text).unwrap_err();
        assert!(error.message.contains("division by zero"));
        let start = error.span.offset();
        assert_eq!(&text[start..start + error.span.len()], "12 / x");
        assert_eq!(vm.session.env.get("out").unwrap().to_string(), "[4, 3]");
        let tail = "next(source)";
        let ast = u_syntax::parse(FILE, tail).unwrap();
        assert!(matches!(vm.run(&ast, FILE, tail), Ok(Value::Int(10))));
    }
}
