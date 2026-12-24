use std::{any::Any, cell::Cell, collections::HashMap, fmt::Write, rc::Rc};
use u_runtime::{
    Engine, Interpreter, Value,
    foreign::{CallArgs, ForeignValue},
};

fn run(vm: &mut Interpreter, text: &str) -> Value {
    let program = u_syntax::parse("lifetime.u", text).unwrap();
    vm.run(&program, "lifetime.u", text).unwrap()
}

#[test]
fn interpreter_drop_releases_recursive_definitions_and_prelude() {
    for _ in 0..20 {
        let mut vm = Interpreter::default();
        let Value::Tuple(values) = run(
            &mut vm,
            r#"
fn recursive(n:int)->int: if n == 0: 1 else: recursive(n-1)
class Loop { fn selfRef() -> Loop: self }
enum Tree { Leaf Node(Tree) fn identity(tree: Tree) -> Tree: tree }
(recursive, Loop, Tree, Option, Result, isSome)
"#,
        ) else {
            panic!("tuple")
        };
        let [
            Value::Function(recursive),
            Value::Class(class),
            Value::Enum(tree),
            Value::Enum(option),
            Value::Enum(result),
            Value::Function(helper),
        ] = values.as_slice()
        else {
            panic!("definitions")
        };
        let probes = (
            Rc::downgrade(recursive),
            Rc::downgrade(class),
            Rc::downgrade(tree),
            Rc::downgrade(option),
            Rc::downgrade(result),
            Rc::downgrade(helper),
        );
        drop(values);
        drop(vm);
        assert_eq!(
            (
                probes.0.strong_count(),
                probes.1.strong_count(),
                probes.2.strong_count(),
                probes.3.strong_count(),
                probes.4.strong_count(),
                probes.5.strong_count()
            ),
            (0, 0, 0, 0, 0, 0)
        );
    }
}

#[test]
fn collection_preserves_reachable_escaping_closures_and_reclaims_dead_groups() {
    let mut vm = Interpreter::default();
    run(
        &mut vm,
        r#"
fn make(start: int) -> any {
    let total = start
    fn inc(n:int) -> int {
        if n == 0 { return total }
        total++
        inc(n - 1)
    }
    inc
}
"#,
    );
    let callable = run(&mut vm, "make(40)");
    let Value::Function(function) = &callable else {
        panic!("callable")
    };
    let weak = Rc::downgrade(function);
    vm.collect_garbage();
    assert!(weak.strong_count() > 0);
    assert_eq!(
        vm.call_value(callable.clone(), CallArgs::positional(vec![Value::Int(2)]))
            .unwrap()
            .to_string(),
        "42"
    );
    vm.collect_garbage();
    assert_eq!(
        vm.call_value(callable, CallArgs::positional(vec![Value::Int(1)]))
            .unwrap()
            .to_string(),
        "43"
    );
    vm.collect_garbage();
    assert_eq!(weak.strong_count(), 0);
}

#[test]
fn collection_releases_mutually_referencing_instances_and_containers() {
    let mut vm = Interpreter::default();
    let Value::Instance(node) = run(
        &mut vm,
        r#"
class Node { let next: any = () }
fn cycle() -> Node {
    let a = Node()
    let b = Node()
    a.next = b
    b.next = a
    a
}
cycle()
"#,
    ) else {
        panic!("instance")
    };
    let weak = Rc::downgrade(&node);
    drop(node);
    vm.collect_garbage();
    assert_eq!(weak.strong_count(), 0);
    let Value::Array(array) = run(
        &mut vm,
        r#"
fn arrays() -> any {
    let a = []
    a.push(&a)
    a.push(a.push)
    a
}
arrays()
"#,
    ) else {
        panic!("array")
    };
    let weak = {
        let Value::Method(receiver, _) = &array.borrow()[1] else {
            panic!("method")
        };
        let Value::Array(actual) = &**receiver else {
            panic!("receiver")
        };
        Rc::downgrade(actual)
    };
    // The copied array holds the method bound to its original receiver.
    assert!(weak.strong_count() > 0);
    drop(array);
    vm.collect_garbage();
    assert_eq!(weak.strong_count(), 0);
}

thread_local! {static FINALIZERS:Cell<usize>=const{Cell::new(0)};}
fn finalize() {
    FINALIZERS.with(|n| n.set(n.get() + 1));
}

#[test]
fn callback_context_does_not_own_the_session_and_runs_unique_finalizers() {
    FINALIZERS.with(|n| n.set(0));
    let mut vm = Interpreter::default();
    let context = vm.callback_context();
    context.on_drop(finalize);
    context.clone().on_drop(finalize);
    let object = run(
        &mut vm,
        "class Counter { let n: int = 1; fn get() -> int: self.n }\nCounter()",
    );
    assert!(context.is_alive());
    context
        .set_member(object.clone(), "n", Value::Int(42))
        .unwrap();
    let get = context.get_member(object.clone(), "get").unwrap();
    assert_eq!(
        context
            .call_value(get.clone(), CallArgs::default())
            .unwrap()
            .to_string(),
        "42"
    );
    assert!(
        context
            .set_member(object, "n", Value::Bool(false))
            .unwrap_err()
            .contains("expected int")
    );
    drop(vm);
    assert!(!context.is_alive());
    assert!(
        context
            .call_value(get, CallArgs::default())
            .unwrap_err()
            .contains("expired")
    );
    FINALIZERS.with(|n| assert_eq!(n.get(), 1));
}

#[test]
fn dropping_an_escaped_recursive_callable_after_the_owner_releases_it() {
    let value = {
        let mut vm = Interpreter::default();
        run(
            &mut vm,
            "fn recurse(n:int)->int: if n==0: 42 else: recurse(n-1)\nrecurse",
        )
    };
    let Value::Function(function) = &value else {
        panic!("function")
    };
    let weak = Rc::downgrade(function);
    let mut other = Interpreter::default();
    assert_eq!(
        other
            .call_value(value, CallArgs::positional(vec![Value::Int(2)]))
            .unwrap()
            .to_string(),
        "42"
    );
    other.collect_garbage();
    assert_eq!(weak.strong_count(), 0);
}

#[test]
fn nested_closures_and_associated_methods_keep_only_the_owners_they_need() {
    let mut vm = Interpreter::default();
    let factory = run(
        &mut vm,
        r#"
fn make() -> any {
    enum Local {
        Ready
        fn get() -> Local: Ready
    }
    Local.get
}
make()
"#,
    );
    vm.collect_garbage();
    assert_eq!(
        vm.call_value(factory, CallArgs::default())
            .unwrap()
            .to_string(),
        "Ready"
    );
    let closure = run(
        &mut vm,
        r#"
fn outer() -> any {
    fn factorial(n:int) -> int: if n == 0: 1 else: n * factorial(n-1)
    || factorial(4)
}
outer()
"#,
    );
    vm.collect_garbage();
    assert_eq!(
        vm.call_value(closure, CallArgs::default())
            .unwrap()
            .to_string(),
        "24"
    );
}

struct Probe(Option<Box<dyn FnOnce()>>);

impl Drop for Probe {
    fn drop(&mut self) {
        if let Some(callback) = self.0.take() {
            callback();
        }
    }
}

impl ForeignValue for Probe {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        "probe".into()
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        Ok(Value::Int(42))
    }
    fn export_names(&self) -> Result<Vec<String>, String> {
        Ok(vec!["fallback".into(), "local".into(), "len".into()])
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        unreachable!()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        unreachable!()
    }
}

#[test]
fn escaped_module_function_keeps_prior_handles_but_releases_later_ones_on_drop() {
    let source = r#"
pub let prior:any=()
let n=0
pub fn bump()->int { n++; n }
pub let later:any=()
pub fn last()->int: n
"#;
    let ast = u_syntax::parse("module.u", source).unwrap();
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let a = vm.run_module(&ast, "module.u", source).unwrap();
        let b = vm.run_module(&ast, "module.u", source).unwrap();
        let bump = a.borrow().export_value("bump").unwrap();
        let dropped = Rc::new(Cell::new(false));
        let flag = dropped.clone();
        let prior = Probe(Some(Box::new(move || flag.set(true))));
        let context = vm.callback_context();
        let reenter = bump.clone();
        let later = Probe(Some(Box::new(move || {
            let result = context.call_value(reenter, CallArgs::default()).unwrap();
            assert!(matches!(result, Value::Int(1)));
        })));
        a.borrow_mut()
            .set_export("prior", Value::Foreign(Rc::new(prior)));
        a.borrow_mut()
            .set_export("later", Value::Foreign(Rc::new(later)));
        // The later handle must be released immediately. Its callback
        // still sees the first module's live cells, even on reentry.
        drop(a);
        assert!(!dropped.get());
        let second = vm.call_value(bump, CallArgs::default()).unwrap();
        assert!(matches!(second, Value::Int(2)));
        assert!(dropped.get());
        let other = b.borrow().export_value("last").unwrap();
        assert!(matches!(
            vm.call_value(other, CallArgs::default()).unwrap(),
            Value::Int(0)
        ));
    }
}

#[test]
fn wide_module_captures_survive_merges_shadowing_and_collection_of_shared_cycles() {
    let mut source = String::from(
        r#"
pub let anchor:any=()
let seed=1
fn early()->int:len("ab")
"#,
    );
    for i in 0..65 {
        writeln!(source, "let v{i}={i}").unwrap();
        writeln!(
            source,
            "fn step{i}(n:int=seed)->int: if n==0: v{i} else: step{i}(n-1)+1"
        )
        .unwrap();
    }
    source.push_str(
        r#"
fn len(text:str)->int:99
pub fn owner(n:int)->any {
    if n==0 { return (early(),len("ab"),step0(),step15(),step63(),step64()) }
    || owner(n-1)
}
anchor=step63
seed=2
"#,
    );
    let ast = u_syntax::parse("wide.u", &source).unwrap();
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let module = vm.run_module(&ast, "wide.u", &source).unwrap();
        let anchor = Rc::downgrade(&module.borrow().get_export("anchor").unwrap());
        let owner = module.borrow().export_value("owner").unwrap();
        let escaped = vm
            .call_value(owner, CallArgs::positional([Value::Int(1)]))
            .unwrap();
        drop(module);
        vm.collect_garbage();
        assert!(anchor.upgrade().is_some());
        let result = vm.call_value(escaped, CallArgs::default()).unwrap();
        assert_eq!(result.to_string(), "(2, 99, 2, 17, 65, 66)");
        vm.collect_garbage();
        assert!(anchor.upgrade().is_none());
    }
}

#[test]
fn repl_captures_preserve_publication_order_across_failed_and_repeated_group_imports() {
    const FILE: &str = "submission.u";
    let state = "pub let count=40; pub fn increment() { count++ }";
    let mut vm = Interpreter::default();
    vm.set_engine(Engine::Interpreter);
    vm.set_module_paths(HashMap::from([(
        (FILE.into(), vec!["state".into()]),
        "state.u".into(),
    )]));
    vm.set_module_sources(HashMap::from([(
        "state.u".into(),
        (state.into(), u_syntax::parse("state.u", state).unwrap()),
    )]));
    let mut submit = |source: &str| {
        let ast = u_syntax::parse(FILE, source).unwrap();
        vm.run_submission(&ast.items, FILE, source)
    };
    let (completed, err) =
        submit("fn before()->int: count; use state.{count,missing}").unwrap_err();
    assert_eq!(completed, 1);
    assert!(err.message.contains("does not export"), "{err}");
    submit("fn middle()->int: count; use state.{count,increment}").unwrap();
    submit("fn read()->int: count; use state.{count,increment}").unwrap();
    for call in ["before()", "middle()"] {
        let (_, err) = submit(call).unwrap_err();
        assert!(err.message.contains("unknown variable count"), "{err}");
    }
    let result =
        submit("fn change()->int { increment(); read() }; (change(), change(), count)").unwrap();
    assert_eq!(result.to_string(), "(41, 42, 42)");
}

#[test]
fn wildcard_captures_stay_below_lexical_and_prelude_names_at_each_declaration() {
    let source = r#"
let local=3
pub fn before()->int: fallback
use probe.*
pub fn imported()->(int,int,int): (fallback,local,len("ab"))
let fallback=7
pub fn after()->int: fallback
"#;
    let mut vm = Interpreter::default();
    vm.set_module_paths(HashMap::new());
    vm.set_foreign_module_loader(|_| Ok(Value::Foreign(Rc::new(Probe(None)))));
    let ast = u_syntax::parse("wildcard.u", source).unwrap();
    let module = vm.run_module(&ast, "wildcard.u", source).unwrap();
    let mut call = |name| {
        let f = module.borrow().export_value(name).unwrap();
        vm.call_value(f, CallArgs::default())
    };
    let err = call("before").unwrap_err();
    assert!(err.contains("unknown variable fallback"), "{err}");
    assert_eq!(call("imported").unwrap().to_string(), "(42, 3, 2)");
    assert!(matches!(call("after").unwrap(), Value::Int(7)));
}
