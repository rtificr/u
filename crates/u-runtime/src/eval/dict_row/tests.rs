use super::*;

const FILE: &str = "dict-row.u";

fn fixture(body: &str) -> (Interpreter, Frame, Option<Box<Update>>) {
    let text = format!(
        r#"let d:dict<str,int>={{"hot":9223372036854775807,"old":2}}
let wide:dict<str,float>={{}}
let flags:dict<bool,int>={{}}
let rows:[str]=[]
for x in rows {{ {body} }}"#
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
    let BindingPattern::Name(_, span) = binding else {
        panic!()
    };
    vm.set_expression_types(HashMap::from([(
        FILE.into(),
        vec![(span.clone(), Type::Str)],
    )]));
    let frame = Frame::scoped(vm.session.env.clone(), &Source::new(FILE.into(), text));
    let plan = Update::compile(&vm.session, &frame, binding, body);
    (vm, frame, plan)
}

#[test]
fn a_fused_write_uses_one_tick_and_misses_leave_the_row_intact() {
    let (vm, frame, plan) = fixture("d[x] = d.get(x, 10) + 2");
    let plan = plan.unwrap();
    let session = &vm.session;
    let heap = &session.heap;
    let write = |s: &str| plan.commit(session, &frame, &Value::Str(s.into()), &Value::Unit);
    assert!(write("new").is_some());
    for _ in 1..heap.quiet_ticks() {
        heap.safepoint();
    }
    {
        let _depth = session.reserve_depth(NESTING_LIMIT - 8).unwrap();
        assert!(write("deep").is_none());
    }
    assert!(write("hot").is_none());
    assert_eq!(heap.quiet_ticks(), 1);
    assert!(write("old").is_some());
    assert_eq!(heap.quiet_ticks(), 0);
    assert!(write("pending").is_none());
    assert_eq!(heap.quiet_ticks(), 0);
    let Value::Dict(dict) = frame.env.get("d").unwrap() else {
        panic!()
    };
    let entries = dict.borrow();
    assert_eq!(entries.len(), 3);
    assert!(matches!(entries[0], Value::Int(i64::MAX)));
    assert!(matches!(entries[1], Value::Int(4)));
    assert!(matches!(entries[2], Value::Int(12)));
}

#[test]
fn a_native_prefix_spends_only_complete_pairs_and_resumes_through_an_alias() {
    let word = |s: &str| Value::Str(s.into());
    for budget in [5, 6] {
        let (vm, frame, plan) = fixture("d[x] = d.get(x, 0) + 2");
        let session = &vm.session;
        let rows = vec![word("new"), word("old"), word("tail")];
        let iter = Value::Iterator(Rc::new(RefCell::new(NativeIterator::Values(
            rows.into_iter(),
        ))));
        let alias = iter.clone();
        for _ in budget..session.heap.quiet_ticks() {
            session.heap.safepoint();
        }
        // The first pull has already happened. Its store consumes one
        // tick and the next two pull/store pairs consume four more.
        plan.unwrap()
            .commit(session, &frame, &word("old"), &iter)
            .unwrap();
        assert_eq!(session.heap.quiet_ticks(), budget - 5);
        let Value::Dict(dict) = frame.env.get("d").unwrap() else {
            panic!()
        };
        assert_eq!(dict.borrow().len(), 3);
        assert!(matches!(dict.borrow()[1], Value::Int(6)));
        assert!(matches!(dict.borrow()[2], Value::Int(2)));
        assert!(
            matches!(session.pull(&alias, &frame.source, &(0..0)), Ok(Some(Value::Str(s))) if s == "tail")
        );
    }
}

#[test]
fn a_failed_prefix_row_keeps_its_pull_and_store_ticks() {
    let (vm, frame, plan) = fixture("d[x]++");
    let session = &vm.session;
    let word = |s: &str| Value::Str(s.into());
    let rows = vec![word("after"), word("hot"), word("old")];
    let iter = Value::Iterator(Rc::new(RefCell::new(NativeIterator::BackValues(
        rows.into_iter(),
    ))));
    let budget = session.heap.quiet_ticks();
    plan.unwrap()
        .commit(session, &frame, &word("old"), &iter)
        .unwrap();
    assert_eq!(session.heap.quiet_ticks(), budget - 3);
    let Value::Dict(dict) = frame.env.get("d").unwrap() else {
        panic!()
    };
    assert!(matches!(dict.borrow()[0], Value::Int(i64::MAX)));
    assert!(matches!(dict.borrow()[1], Value::Int(4)));
    for expected in ["hot", "after"] {
        assert!(
            matches!(session.pull(&iter, &frame.source, &(0..0)), Ok(Some(Value::Str(s))) if s == expected)
        );
    }
}

#[test]
fn live_contracts_borrows_engine_and_inference_guard_stores() {
    let (mut vm, frame, plan) = fixture("d[x] = d.get(x, 3) * 5");
    let plan = plan.unwrap();
    let write = |vm: &Interpreter, row: &Value| plan.commit(&vm.session, &frame, row, &Value::Unit);
    let key = Value::Str("k".into());
    let out = frame.env.binding("d").unwrap();
    let Value::Dict(dict) = frame.env.get("d").unwrap() else {
        panic!()
    };
    {
        let _held = dict.borrow();
        assert!(write(&vm, &key).is_none());
    }
    out.borrow_mut().value = frame.env.get("wide").unwrap();
    assert!(write(&vm, &key).is_none());
    out.borrow_mut().value = frame.env.get("flags").unwrap();
    assert!(write(&vm, &key).is_none());
    assert!(write(&vm, &Value::Bool(true)).is_none());
    out.borrow_mut().value = Value::Dict(dict.clone());
    vm.set_engine(Engine::Interpreter);
    assert!(write(&vm, &key).is_none());
    vm.set_engine(Engine::Auto);
    vm.set_expression_types(Default::default());
    assert!(write(&vm, &key).is_none());
    assert_eq!(dict.borrow().len(), 2);
}

#[test]
fn index_updates_require_existing_keys_and_pure_matching_operands() {
    for body in ["d[x]++", "d[x] *= 4", "d[x] = d[x] - 1"] {
        let (vm, frame, plan) = fixture(body);
        let plan = plan.unwrap();
        let write = |s: &str| plan.commit(&vm.session, &frame, &Value::Str(s.into()), &Value::Unit);
        assert!(write("absent").is_none(), "{body}");
        assert!(write("old").is_some(), "{body}");
    }
    for body in [
        "d[x] = d.get(x, side()) + 1",
        "d[x] = d.get(other, 1) + 2",
        "d[x] = wide.get(x, 0) + 1",
        "x[x] = x.get(x, 0) + 1",
        "d[x] = d.get(x, 0) + delta",
        "d[x] = d[other] + 1",
        "d[x] += 2; d[x]++",
    ] {
        assert!(fixture(body).2.is_none(), "{body}");
    }
}

#[test]
fn primitive_keys_order_and_existing_slots_match_the_interpreter() {
    let text = r#"
let d:dict<str,int>={}
let rows=["b","a","b"]
for k in rows { d[k] = d.get(k, 7) + 2 }
let original = &d["b"]
for k in rows { d[k] += 1 }
assert(*original==13 && d.keys()==["b","a"])
let weights:dict<bool,float>={}
for k in [true,false,true] { weights[k] = weights.get(k,1.5) * 2.0 }
assert(weights[true]==6.0 && weights[false]==3.0)
let nums:dict<int,int>={}
for k in range(2100) { nums[k] = nums.get(k, 4) * 3 }
for k in range(2099,-1,-1) { nums[k]-- }
assert(nums.len()==2100 && nums[0]==11 && nums[2099]==11)
"#;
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
