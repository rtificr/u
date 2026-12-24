use super::*;

const WINDOW: &str = r#"
    ids.append(x)
    flags.push(true)
    if ids.len() == limit { yield ids; ids.clear(); flags.clear() }
"#;

fn fixture(body: &str) -> (Interpreter, Rc<Function>, Frame) {
    let text = format!(
        r#"
        let ids:[int]=[]
        let flags:[bool]=[]
        let floats:[float]=[]
        let limit=3
        fn* group()->Iterator<[int]> {{
            for x in [1,2,3,4] {{ {body} }}
        }}
        group
    "#
    );
    let path = "append.u";
    let ast = u_syntax::parse(path, &text).unwrap();
    let info = u_types::analyze(&ast, path, &text, &[], &HashMap::new());
    assert!(info.errors.is_empty(), "{:?}", info.errors);
    let mut vm = Interpreter::default();
    vm.set_expression_types(HashMap::from([(path.into(), info.expr_types)]));
    let Value::Function(function) = vm.run(&ast, path, &text).unwrap() else {
        panic!("expected a generator function")
    };
    let frame = Frame::scoped(function.env.clone(), &function.source);
    (vm, function, frame)
}

fn plan(function: &Function) -> Option<&Plan> {
    let Body::Generator(program) = &function.body else {
        panic!("generator")
    };
    program.steps.iter().find_map(|step| match &step.op {
        Op::Next(_, plan) => plan.as_deref(),
        _ => None,
    })
}

fn raw(input: NativeIterator) -> Value {
    Value::Iterator(Rc::new(RefCell::new(input)))
}

#[test]
fn prefix_stops_before_yield_and_charges_every_pull_and_track() {
    let (vm, f, frame) = fixture(WINDOW);
    let plan = plan(&f).unwrap();
    let input = raw(NativeIterator::Values(
        (1..=5).map(Value::Int).collect::<Vec<_>>().into_iter(),
    ));
    let heap = &vm.session.heap;
    let ticks = heap.quiet_ticks();
    assert_eq!(plan.consume(&vm.session, &frame, &input), Some(2));
    assert_eq!(heap.quiet_ticks(), ticks - 6);
    assert_eq!(frame.env.get("ids").unwrap().to_string(), "[1, 2]");
    assert_eq!(frame.env.get("flags").unwrap().to_string(), "[true, true]");
    assert_eq!(plan.consume(&vm.session, &frame, &input), Some(0));
    assert_eq!(heap.quiet_ticks(), ticks - 6);
    assert!(matches!(
        vm.session.pull(&input, &frame.source, &(0..0)),
        Ok(Some(Value::Int(3)))
    ));
    // The next prefix must see a changed threshold.
    frame.env.binding("limit").unwrap().borrow_mut().value = Value::Int(4);
    assert_eq!(plan.consume(&vm.session, &frame, &input), Some(1));
    assert_eq!(frame.env.get("ids").unwrap().to_string(), "[1, 2, 4]");
}

#[test]
fn guards_do_not_advance_a_cursor_or_store_a_partial_row() {
    let (mut vm, f, frame) = fixture(WINDOW);
    let plan = plan(&f).unwrap();
    let input = raw(NativeIterator::Range(1..5));
    vm.set_engine(Engine::Interpreter);
    assert_eq!(plan.consume(&vm.session, &frame, &input), Some(0));
    vm.set_engine(Engine::Auto);
    {
        let _depth = vm.session.reserve_depth(NESTING_LIMIT - 3).unwrap();
        assert_eq!(plan.consume(&vm.session, &frame, &input), Some(0));
    }
    let flags = frame.env.binding("flags").unwrap();
    let original = std::mem::replace(&mut flags.borrow_mut().value, frame.env.get("ids").unwrap());
    assert_eq!(plan.consume(&vm.session, &frame, &input), None);
    flags.borrow_mut().value = original;
    assert_eq!(frame.env.get("ids").unwrap().to_string(), "[]");
    assert_eq!(plan.consume(&vm.session, &frame, &input), Some(2));
    frame.env.binding("limit").unwrap().borrow_mut().value = Value::Int(12);
    vm.set_expression_types(Default::default());
    assert_eq!(plan.consume(&vm.session, &frame, &input), None);
    assert!(matches!(
        vm.session.pull(&input, &frame.source, &(0..0)),
        Ok(Some(Value::Int(3)))
    ));
}

#[test]
fn a_required_conversion_disables_further_attempts_for_this_loop() {
    let (vm, f, frame) = fixture("floats.append(x)");
    let input = raw(NativeIterator::Range(1..5));
    assert_eq!(plan(&f).unwrap().consume(&vm.session, &frame, &input), None);
    assert_eq!(frame.env.get("floats").unwrap().to_string(), "[]");
    assert!(matches!(
        vm.session.pull(&input, &frame.source, &(0..0)),
        Ok(Some(Value::Int(1)))
    ));
}

#[test]
fn collection_budget_never_splits_a_row() {
    for ticks in 0..=5 {
        let (vm, f, frame) = fixture(WINDOW);
        let heap = &vm.session.heap;
        for _ in ticks..heap.quiet_ticks() {
            heap.safepoint();
        }
        let input = raw(NativeIterator::Range(1..4));
        let completed = plan(&f)
            .unwrap()
            .consume(&vm.session, &frame, &input)
            .unwrap();
        assert_eq!(completed, ticks / 3);
        assert_eq!(heap.quiet_ticks(), ticks % 3);
        assert!(
            matches!(vm.session.pull(&input, &frame.source, &(0..0)), Ok(Some(Value::Int(n))) if n == completed as i64 + 1)
        );
    }
}

#[test]
fn an_inexact_item_stays_at_the_head_for_ordinary_narrowing() {
    let (vm, f, frame) = fixture("ids.push(x)");
    let input = raw(NativeIterator::Values(
        vec![Value::Int(1), Value::Bool(false), Value::Int(3)].into_iter(),
    ));
    assert_eq!(
        plan(&f).unwrap().consume(&vm.session, &frame, &input),
        Some(1)
    );
    assert_eq!(frame.env.get("ids").unwrap().to_string(), "[1]");
    assert!(matches!(
        vm.session.pull(&input, &frame.source, &(0..0)),
        Ok(Some(Value::Bool(false)))
    ));
}

#[test]
fn unknown_effects_and_shadowed_names_decline_the_whole_loop() {
    for body in [
        "ids.append(x+1)",
        "ids.append(...[x])",
        "ids.append(x); flags.clear()",
        "ids.append(x); if ids.len()==x { yield ids }",
        "ids.append(x); if ids.len()==3 {yield ids} else {flags.push(false)}",
        "ids.append(x); if ids.len()==3 {yield ids}; ids.clear()",
        "ids.append(x); let alias=&x",
    ] {
        let (_, f, _) = fixture(body);
        assert!(plan(&f).is_none(), "{body}");
    }
}

// A collection can make the current iteration take a branch it would have
// skipped. Observe both writes and change the threshold from a finalizer.
struct Watch {
    seen: Rc<Cell<(usize, usize)>>,
    frame: Frame,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let len = |name| {
            let Some(Value::Array(array)) = self.frame.env.get(name) else {
                unreachable!()
            };
            array.borrow().len()
        };
        self.seen.set((len("ids"), len("flags")));
        self.frame.env.binding("limit").unwrap().borrow_mut().value = Value::Int(2);
    }
}

impl ForeignValue for Watch {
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
        unreachable!()
    }
}

#[test]
fn a_pending_finalizer_runs_at_the_original_write() {
    // One outer pull, then one pull and two tracks per row.
    for (budget, expected) in [(5, (1, 1)), (6, (2, 1))] {
        for engine in [Engine::Interpreter, Engine::Auto] {
            let (mut vm, f, frame) = fixture(WINDOW);
            vm.set_engine(engine);
            let cursor = vm
                .call_value(Value::Function(f.clone()), CallArgs::default())
                .unwrap();
            let seen = Rc::new(Cell::new((0, 0)));
            let cycle = Rc::new(RefCell::new(Vec::new()));
            cycle.borrow_mut().extend([
                Value::Array(cycle.clone()),
                Value::Foreign(Rc::new(Watch {
                    seen: seen.clone(),
                    frame,
                })),
            ]);
            let heap = &vm.session.heap;
            heap.track(&cycle);
            drop(cycle);
            for _ in budget..heap.quiet_ticks() {
                heap.safepoint();
            }
            let Ok(Some(item)) = vm.session.pull(&cursor, &f.source, &(0..0)) else {
                panic!("missing first yield");
            };
            assert_eq!(seen.get(), expected, "{engine:?}");
            assert_eq!(item.to_string(), "[1, 2]", "{engine:?}");
        }
    }
}

#[test]
fn depth_guards_preserve_the_failing_site_and_any_earlier_writes() {
    fn observe(engine: Engine, room: usize) -> (String, usize, String, String) {
        let (mut vm, f, frame) = fixture(WINDOW);
        vm.set_engine(engine);
        let cursor = vm
            .call_value(Value::Function(f.clone()), CallArgs::default())
            .unwrap();
        let _outer = vm.session.reserve_depth(NESTING_LIMIT - room).unwrap();
        let (result, site) = match vm.session.pull(&cursor, &f.source, &(0..0)) {
            Ok(Some(row)) => (row.to_string(), 0),
            Err(Signal::Error(err)) => (err.message, err.span.offset()),
            _ => panic!("expected a yield or a nesting error"),
        };
        (
            result,
            site,
            frame.env.get("ids").unwrap().to_string(),
            frame.env.get("flags").unwrap().to_string(),
        )
    }
    for room in 8..=16 {
        assert_eq!(
            observe(Engine::Auto, room),
            observe(Engine::Interpreter, room),
            "remaining depth {room}"
        );
    }
}
