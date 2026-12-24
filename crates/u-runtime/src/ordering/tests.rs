use super::*;

const FILE: &str = "ordering-key.u";

fn run(vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
    vm.run(&u_syntax::parse(FILE, text).unwrap(), FILE, text)
}

#[test]
fn checked_tuple_keys_keep_stable_ties_and_return_the_original_item() {
    let text = r#"
let rows = [("z", 2), ("a", 1), ("b", 2), ("y", 1)]
fn score(row: (str, int), /) -> int { return row[-1] }
assert(sorted(rows, key: |r| r[1], reverse: true) == [rows[0], rows[2], rows[1], rows[3]])
assert(sorted(rows, key: |r| r[0]) == [rows[1], rows[2], rows[3], rows[0]])
assert(sorted(rows, key: score) == [rows[1], rows[3], rows[0], rows[2]])
assert(min(rows, key: score) == rows[1])
assert(max(rows, key: |r| r[1]) == rows[0])
assert(min(rows, key: |r| r[-1]) == rows[1])
assert(max(rows, key: |r| r[0]) == rows[0])
assert(sorted([2,1,3,4], key: |n| n%2) == [2,4,1,3])
score
"#;
    let ast = u_syntax::parse(FILE, text).unwrap();
    let info = u_types::analyze(&ast, FILE, text, &[], &HashMap::new());
    assert!(info.errors.is_empty(), "{:?}", info.errors);
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_expression_types(HashMap::from([(FILE.into(), info.expr_types.clone())]));
        let key = vm.run(&ast, FILE, text).unwrap();
        let row = Value::Tuple(vec![Value::Str("a".into()), Value::Int(1)]);
        let projection = TupleKey::parse(&key).unwrap();
        assert_eq!(
            matches!(projection.project(&vm.session, &row), Some(Value::Int(1))),
            engine == Engine::Auto
        );
        let _near_limit = vm.session.reserve_depth(NESTING_LIMIT - 6).unwrap();
        assert!(projection.project(&vm.session, &row).is_none());
    }
}

#[test]
fn projection_keeps_argument_and_result_contracts_including_unselected_fields() {
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        run(
            &mut vm,
            r#"
let rows = [("a", 9007199254740993), ("b", 9007199254740992)]
fn wide_input(r:(str,float))->float:r[1]
fn wide_output(r:any)->float:r[1]
assert(min(rows,key:wide_input)==rows[0])
assert(sorted(rows,key:wide_output)==rows)
assert(min(...rows,key:|r| r[1])==rows[1])
let mixed = [(1,3), [2,1], (3,2)]
assert(sorted(mixed,key:|r| r[1])==[[2,1], (3,2), (1,3)])
let index = 0
assert(max(mixed,key:|r| r[index])==mixed[2])
let visits=0
fn observe(r:any, bias:int=visits++) -> int: r[1]
assert(max(rows,key:observe)==rows[0] && visits==2)
let scale=1
fn* stream()->Iterator<int> { yield 2; scale = -1; yield 3 }
assert(min(stream(),key:|n:int| n*scale)==3)
"#,
        )
        .unwrap();
        let error = run(
            &mut vm,
            "fn strict(r:(int,int))->int:r[1]; sorted(rows,key:strict)",
        )
        .unwrap_err();
        assert!(error.message.contains("int"), "{error}");
    }
}

#[test]
fn an_index_miss_reports_the_actual_site_and_preserves_cursor_consumption() {
    for engine in [Engine::Interpreter, Engine::Auto] {
        for name in ["sorted", "min", "max"] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let text = format!("let it=iter([(0,1,3),(2,3),(4,5,6)]); {name}(it,key:|r| r[2])");
            let error = run(&mut vm, &text).unwrap_err();
            assert_eq!(error.message, "tuple index out of bounds");
            assert_eq!(error.span.offset(), text.rfind('2').unwrap());
            assert_eq!(error.trace[0].span.offset(), text.find(name).unwrap());
            let rest = if name == "sorted" {
                "None"
            } else {
                "Some((4,5,6))"
            };
            run(&mut vm, &format!("assert(it.next()=={rest})")).unwrap();
        }
    }
}

#[test]
fn projected_callbacks_spend_only_the_original_cursor_ticks() {
    let mut vm = Interpreter::default();
    let key = run(&mut vm, "|row| row[1]").unwrap();
    let Value::Function(fun) = &key else { panic!() };
    for builtin in [Builtin::Sorted, Builtin::Min, Builtin::Max] {
        let row = Value::Tuple(vec![Value::Int(0), Value::Bool(true)]);
        let mut args = CallArgs::positional([Value::Tuple(vec![row.clone(), row])]);
        args.named.insert("key".into(), key.clone());
        let before = vm.session.heap.quiet_ticks();
        vm.call_value(Value::Builtin(builtin), args).unwrap();
        // Two items, exhaustion and the external call boundary.
        assert_eq!(before - vm.session.heap.quiet_ticks(), 4);
        // A normal function invocation would try compiling a scalar leaf.
        assert!(fun.leaf.get().is_none());
    }
}
