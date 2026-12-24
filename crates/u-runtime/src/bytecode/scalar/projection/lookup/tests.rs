use super::*;

const FILE: &str = "lookup-row.u";

fn fixture(body: &str) -> (Interpreter, Option<Lookup>) {
    let text = format!(
        r#"let vocab:dict<str,int>={{"old":9}}
let wide:dict<str,float>={{"old":1.5}}
let flags:dict<bool,int>={{}}
let mixed:dict<str,any>={{"old":[0]}}
let rows:[str]=[]; [{body}]"#
    );
    let ast = u_syntax::parse(FILE, &text).unwrap();
    let mut vm = Interpreter::default();
    vm.run(&ast, FILE, &text).unwrap();
    let Some(Stmt::Expr(expr)) = ast.items.last() else {
        panic!()
    };
    let ExprKind::Comprehension {
        clauses, element, ..
    } = &expr.kind
    else {
        panic!()
    };
    let clause = &clauses[0];
    let BindingPattern::Name(_, span) = &clause.binding else {
        panic!()
    };
    vm.set_expression_types(HashMap::from([(
        FILE.into(),
        vec![(span.clone(), Type::Str)],
    )]));
    let frame = Frame::scoped(vm.session.env.clone(), &Source::new(FILE.into(), text));
    let plan = Lookup::compile(&vm.session, &frame, clause, element);
    (vm, plan)
}

#[test]
fn vocabulary_ids_use_live_lengths_and_charge_both_hits_and_misses() {
    let (vm, plan) = fixture("vocab.setdefault(w,vocab.len()) for w in rows");
    let plan = plan.unwrap();
    let session = &vm.session;
    let heap = &session.heap;
    let id = |word: &str| plan.evaluate(session, &Value::Str(word.into()));
    for _ in 3..heap.quiet_ticks() {
        heap.safepoint();
    }
    {
        let _depth = session.reserve_depth(NESTING_LIMIT - 5).unwrap();
        assert!(id("deep").is_none());
    }
    assert!(matches!(id("one"), Some(Value::Int(1))));
    assert!(matches!(id("old"), Some(Value::Int(9))));
    assert!(matches!(id("two"), Some(Value::Int(2))));
    assert_eq!(heap.quiet_ticks(), 0);
    assert!(id("pending").is_none());
    assert!(id("old").is_none());
    let Value::Dict(dict) = session.env.get("vocab").unwrap() else {
        panic!()
    };
    assert_eq!(dict.borrow().len(), 3);
}

#[test]
fn get_does_not_narrow_its_default_or_spend_a_tick() {
    for (body, missing) in [
        ("vocab.get(w) for w in rows", Value::Unit),
        ("vocab.get(w,vocab.len()) for w in rows", Value::Int(1)),
        (
            r#"vocab.get(w,"absent") for w in rows"#,
            Value::Str("absent".into()),
        ),
    ] {
        let (vm, plan) = fixture(body);
        let plan = plan.unwrap();
        let read = |word: &str| plan.evaluate(&vm.session, &Value::Str(word.into()));
        let ticks = vm.session.heap.quiet_ticks();
        assert!(matches!(read("old"), Some(Value::Int(9))));
        let result = read("new").unwrap();
        assert_eq!(result.kind(), missing.kind());
        assert_eq!(result.to_string(), missing.to_string());
        assert_eq!(vm.session.heap.quiet_ticks(), ticks);
    }
}

#[test]
fn a_guard_miss_preserves_the_uncommitted_row_and_collection_budget() {
    let (mut vm, plan) = fixture("vocab.setdefault(w,4) for w in rows");
    let plan = plan.unwrap();
    let env = vm.session.env.clone();
    let cell = env.binding("vocab").unwrap();
    let original = env.get("vocab").unwrap();
    let key = Value::Str("old".into());
    let ticks = vm.session.heap.quiet_ticks();
    // Even a hit must check the supplied default against the new storage.
    for name in ["wide", "mixed", "flags"] {
        cell.borrow_mut().value = env.get(name).unwrap();
        assert!(plan.evaluate(&vm.session, &key).is_none(), "{name}");
    }
    // flags accepts bool keys, but the row still requires a str.
    assert!(plan.evaluate(&vm.session, &Value::Bool(true)).is_none());
    cell.borrow_mut().value = Value::Dict(Rc::new(RefCell::new(IndexMap::new())));
    assert!(plan.evaluate(&vm.session, &key).is_none());
    cell.borrow_mut().value = original;
    let Value::Dict(dict) = env.get("vocab").unwrap() else {
        panic!()
    };
    {
        let _held = dict.borrow();
        assert!(plan.evaluate(&vm.session, &key).is_none());
    }
    vm.set_engine(Engine::Interpreter);
    assert!(plan.evaluate(&vm.session, &key).is_none());
    vm.set_engine(Engine::Auto);
    vm.set_expression_types(Default::default());
    assert!(plan.evaluate(&vm.session, &key).is_none());
    assert_eq!(vm.session.heap.quiet_ticks(), ticks);
    assert_eq!(dict.borrow().len(), 1);
}

#[test]
fn the_plan_neither_pins_the_receiver_nor_trusts_a_dynamic_import() {
    let (vm, plan) = fixture("vocab.get(w) for w in rows");
    let plan = plan.unwrap();
    plan.receiver.upgrade().unwrap().borrow_mut().dynamic_import = true;
    assert!(
        plan.evaluate(&vm.session, &Value::Str("old".into()))
            .is_none()
    );
    drop(vm);
    assert!(plan.receiver.upgrade().is_none());
}

#[test]
fn only_direct_unfiltered_calls_with_trivial_arguments_are_eligible() {
    for body in [
        "vocab.get(w) for w in rows if true",
        "vocab.get(vocab) for vocab in rows",
        "vocab.get(other,0) for w in rows",
        "vocab.get(w,side()) for w in rows",
        "vocab.setdefault(w,wide.len()) for w in rows",
        "vocab.setdefault(w,vocab.len(1)) for w in rows",
        "vocab.setdefault(w,default:0) for w in rows",
        "vocab.get(...[w]) for w in rows",
    ] {
        assert!(fixture(body).1.is_none(), "{body}");
    }
}

#[test]
fn a_suspended_lookup_observes_a_rebound_dictionary() {
    let text = r#"
let vocab:dict<str,int>={}
let size=vocab.len
let ids=(vocab.setdefault(w,vocab.len()) for w in ["a","a","b"])
assert(next(ids)==0)
vocab={"a":7}
assert(next(ids)==7 && next(ids)==1)
assert(size()==1 && vocab.keys()==["a","b"])
assert([vocab.get(w,99) for w in ["a","missing","b"]]==[7,99,1])
"#;
    let ast = u_syntax::parse(FILE, text).unwrap();
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.run(&ast, FILE, text).unwrap();
    }
}
