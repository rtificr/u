//! Closed numeric functions reached through ordinary interpreter and host calls.
use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use u_runtime::{
    Engine, Interpreter, Value,
    foreign::{CallArgs, ForeignValue},
};
use u_types::Type;

const FILE: &str = "kernels.u";

struct OnDrop(Box<dyn Fn()>);
impl Drop for OnDrop {
    fn drop(&mut self) {
        (self.0)();
    }
}
impl ForeignValue for OnDrop {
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
        "finalizer".into()
    }
}

fn run(vm: &mut Interpreter, source: &str) -> Value {
    let program = u_syntax::parse(FILE, source).unwrap();
    let checked = u_types::analyze(&program, FILE, source, &[], &HashMap::new());
    assert!(checked.errors.is_empty(), "{source}\n{:?}", checked.errors);
    vm.set_expression_types(HashMap::from([(FILE.into(), checked.expr_types)]));
    vm.run(&program, FILE, source).unwrap()
}

#[test]
fn collection_during_a_loop_can_reenter_and_replace_checked_binding_types() {
    let text = r#"
fn hold(token:any)->any {
    let cycle:any=()
    cycle=|| token
    cycle
}
fn fold(n:int)->int {
    let total:int=0
    for i in range(n) { total+=i }
    total
}
(hold,fold)
"#;
    // The typed function can enter the scalar VM. The dynamic argument
    // keeps the caller in the interpreter, where range rows can be grouped.
    for signature in ["n:int", "n:any"] {
        let text = text.replace("n:int", signature);
        let i = text.find("i in range").unwrap();
        for engine in [Engine::Interpreter, Engine::Auto] {
            let vm = Rc::new(RefCell::new(Interpreter::default()));
            vm.borrow_mut().set_engine(engine);
            let Value::Tuple(fns) = run(&mut vm.borrow_mut(), &text) else {
                panic!()
            };
            let context = vm.borrow().callback_context();
            let calls = Rc::new(Cell::new(0));
            let marker = OnDrop(Box::new({
                let calls = calls.clone();
                let handle = Rc::downgrade(&vm);
                let context = context.clone();
                let fold = fns[1].clone();
                move || {
                    calls.set(calls.get() + 1);
                    let result = context
                        .call_value(fold.clone(), CallArgs::positional([Value::Int(3)]))
                        .unwrap();
                    assert!(matches!(result, Value::Int(3)));
                    handle
                        .upgrade()
                        .unwrap()
                        .borrow_mut()
                        .set_expression_types(HashMap::from([(
                            FILE.into(),
                            vec![(i..i + 1, Type::Bool)],
                        )]));
                }
            }));
            // Once the caller drops the result only a lexical cycle owns the
            // finalizer. It runs at the next automatic collection in fold.
            let held = context
                .call_value(
                    fns[0].clone(),
                    CallArgs::positional([Value::Foreign(Rc::new(marker))]),
                )
                .unwrap();
            drop(held);
            assert_eq!(calls.get(), 0);
            // A scalar assignment is not a second collection tick. Otherwise
            // the reference engine runs this finalizer before the VM, replacing
            // the binding type during a call that should succeed in both.
            let short =
                context.call_value(fns[1].clone(), CallArgs::positional([Value::Int(1200)]));
            assert_eq!(calls.get(), 0, "{engine:?}");
            assert!(matches!(short, Ok(Value::Int(719400))), "{engine:?}");
            let result =
                context.call_value(fns[1].clone(), CallArgs::positional([Value::Int(5000)]));
            assert_eq!(calls.get(), 1);
            let error = result.unwrap_err();
            assert!(
                error.contains("expected bool, found int"),
                "{engine:?} {error}"
            );
            // Future calls must not reuse the original graph's storage hints.
            assert!(
                context
                    .call_value(fns[1].clone(), CallArgs::positional([Value::Int(1)]))
                    .is_err()
            );
        }
    }
}

#[test]
fn repeated_activations_clear_locals_operands_and_nested_ranges() {
    let source = r#"
fn compute(n:int, scale:float)->float {
    let total:float=0
    for i in range(n) {
        if i%2==0 { continue }
        for j in range(i) {
            if j>=2 { break }
            total += scale*(i+j)
            if total>100 { return total }
        }
    }
    total
}
compute
"#;
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let function = run(&mut vm, source);
        for n in [8i64, 2, 0, 100, 1, -1, 10] {
            let mut expected = 0;
            'outer: for i in 0..n {
                if i % 2 == 0 {
                    continue;
                }
                for j in 0..i.min(2) {
                    expected += 2 * (i + j);
                    if expected > 100 {
                        break 'outer;
                    }
                }
            }
            let mut args = CallArgs::default();
            args.named.insert("scale".into(), Value::Int(2));
            args.named.insert("n".into(), Value::Int(n));
            let value = vm.call_value(function.clone(), args).unwrap();
            assert!(
                matches!(value,Value::Float(v) if v==expected as f64),
                "{engine:?} n={n} {value}"
            );
            vm.collect_garbage();
        }
    }
}

#[test]
fn body_errors_keep_caller_trace_and_do_not_replay_operands() {
    for body in [
        "for i in range(n) {total+=n//(i-3)}",
        "for i in range(n) {total+=1<<(i+60)}",
        "for i in range(0,n,n-n) {total+=i}",
        "while n>0 {n-=1; total+=100/n}",
    ] {
        let source = format!(
            r#"
let data=[6]
fn compute(n:int)->int {{let total:int=0; {body}; total}}
fn apply()->int: compute(data[0]++)
apply()
"#
        );
        let mut expected = None;
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let ast = u_syntax::parse(FILE, &source).unwrap();
            let checked = u_types::analyze(&ast, FILE, &source, &[], &HashMap::new());
            assert!(checked.errors.is_empty(), "{source}\n{:?}", checked.errors);
            vm.set_expression_types(HashMap::from([(FILE.into(), checked.expr_types)]));
            let error = vm.run(&ast, FILE, &source).unwrap_err();
            let trace = error
                .trace
                .into_iter()
                .map(|site| (site.description, site.span))
                .collect::<Vec<_>>();
            assert_eq!(trace.len(), 2, "{source}");
            let record = (error.message, error.span, trace);
            assert_eq!(
                expected.get_or_insert_with(|| record.clone()),
                &record,
                "{body}"
            );
            let inspect = "data[0]";
            let value = vm
                .run(&u_syntax::parse(FILE, inspect).unwrap(), FILE, inspect)
                .unwrap();
            assert!(matches!(value, Value::Int(7)));
        }
    }
}

#[test]
fn cached_exports_discard_foreign_session_hints_and_keep_lexical_range_identity() {
    let source = "fn compute(n:int)->int {let out:int=0; for i in range(n) {out+=i}; out}\ncompute";
    let mut first = Interpreter::default();
    let function = run(&mut first, source);
    let args = || CallArgs::positional([Value::Int(5)]);
    assert!(matches!(
        first.call_value(function.clone(), args()),
        Ok(Value::Int(10))
    ));
    let mut second = Interpreter::default();
    let i = source.find("i in range").unwrap();
    second.set_expression_types(HashMap::from([(FILE.into(), vec![(i..i + 1, Type::Bool)])]));
    let error = second.call_value(function.clone(), args()).unwrap_err();
    assert!(error.contains("expected bool, found int"), "{error}");
    assert!(matches!(
        first.call_value(function, args()),
        Ok(Value::Int(10))
    ));

    let source = r#"
fn range(n:int)->[int]: [n,n,n]
fn compute(n:int)->int {let out:int=0; for i in range(n) {out+=i}; out}
compute
"#;
    let mut vm = Interpreter::default();
    let custom = run(&mut vm, source);
    assert!(matches!(vm.call_value(custom, args()), Ok(Value::Int(15))));
}
