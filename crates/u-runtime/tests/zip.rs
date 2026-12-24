//! Reference cases cover left-to-right row pulls, strict length probes,
//! callable types, live aliases, reentry, and cycles through zipped cursors.
use std::{any::Any, cell::RefCell, collections::HashMap, rc::Rc};
use u_runtime::{
    Engine, Interpreter, Value,
    foreign::{CallArgs, ForeignValue},
};

const ENGINES: [Engine; 2] = [Engine::Auto, Engine::Interpreter];
fn fresh(engine: Engine) -> Interpreter {
    let mut vm = Interpreter::default();
    vm.set_engine(engine);
    vm
}
fn run(vm: &mut Interpreter, text: &str) -> Result<Value, String> {
    let program = u_syntax::parse("zip.u", text).unwrap_or_else(|error| panic!("{text}\n{error}"));
    vm.run(&program, "zip.u", text).map_err(|e| e.message)
}
fn check(text: &str, expected: &str) {
    let file = "checked-zip.u";
    let ast = u_syntax::parse(file, text).unwrap_or_else(|e| panic!("{e}: {text}"));
    let analysis = u_types::analyze(&ast, file, text, &[], &HashMap::new());
    assert!(analysis.errors.is_empty(), "{:?}\n{text}", analysis.errors);
    for engine in ENGINES {
        let mut vm = fresh(engine);
        vm.set_expression_types(HashMap::from([(file.into(), analysis.expr_types.clone())]));
        vm.set_argument_types(HashMap::from([(
            file.into(),
            analysis.argument_types.clone(),
        )]));
        vm.set_call_contracts(HashMap::from([(
            file.into(),
            analysis.call_contracts.clone(),
        )]));
        let result = vm
            .run(&ast, file, text)
            .unwrap_or_else(|e| panic!("{engine:?}: {e}\n{text}"));
        assert_eq!(result.to_string(), expected, "{engine:?}: {text}");
    }
}

#[test]
fn positional_spreads_callbacks_and_first_class_aliases_keep_their_actual_width() {
    check(
        r#"
let z = zip
let typed:fn([int])->Iterator<(int,)> = z
fn apply(f:fn([int],str,[bool])->Iterator<(int,str,bool)>)->[(int,str,bool)] {
    collect(f([3,4],"ab",[true,false]))
}
let rows=[[0,1],[2,3],[4,5]]
let flags={"strict":true}
let none=zip(strict:true)
(none.next(),collect(z()),collect(typed([42])),apply(z),collect(z(...rows,...:flags)),collect(z(...("q",[9]),strict:true)))
"#,
        "(None, [], [(42,)], [(3, a, true), (4, b, false)], [(0, 2, 4), (1, 3, 5)], [(q, 9)])",
    );
    check(
        r#"
let labels=["cat","dog"]
let weights=[0.25,0.75]
let reader=zip(range(2),labels,weights,strict:true)
labels[0]="fox"
weights.clear()
[(i,label,w) for i,label,w in reader]
"#,
        "[(0, cat, 0.25), (1, dog, 0.75)]",
    );
}

#[test]
fn strict_is_deferred_and_reports_the_first_unequal_position_without_prefetching() {
    for engine in ENGINES {
        for (inputs, message, remaining) in [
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
            let mut vm = fresh(engine);
            let setup = format!("let a,b,c=({inputs}); let z=zip(a,b,c,strict:true); z.next()");
            assert_eq!(run(&mut vm, &setup).unwrap().to_string(), "Some((0, 0, 0))");
            let error = run(&mut vm, "z.next()").unwrap_err();
            assert_eq!(error, format!("zip() {message}"));
            let residual = run(&mut vm, "(collect(a),collect(b),collect(c))").unwrap();
            assert_eq!(residual.to_string(), remaining);
        }
    }
}

#[test]
fn strict_retries_and_successful_exhaustion_retain_the_right_residuals() {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        run(
            &mut vm,
            "let a=range(0); let b=range(2); let c=range(1); let z=zip(a,b,c,strict:true)",
        )
        .unwrap();
        for position in [2, 2, 3] {
            let error = run(&mut vm, "z.next()").unwrap_err();
            assert!(
                error.contains(&format!("argument {position} is longer")),
                "{error}"
            );
        }
        assert_eq!(
            run(&mut vm, "(z.next(),z.next())").unwrap().to_string(),
            "(None, None)"
        );
    }
    check(
        r#"
let c=range(10)
let out=collect(zip(c,c,c))
let rest=range(9)
let zipped=zip(rest,range(0),range(4))
(out,c.next(),zipped.next(),zipped.next(),rest.next())
"#,
        "([(0, 1, 2), (3, 4, 5), (6, 7, 8)], None, None, None, Some(1))",
    );
}

#[test]
fn strict_probe_preserves_generator_errors_and_never_runs_later_inputs() {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let program = r#"
let seen=[]
fn tick(i:int)->int {seen.push(i); 10/i}
let z=zip(range(0),(tick(i) for i in range(3)),(tick(i) for i in range(4,6)),strict:true)
seen
"#;
        assert_eq!(run(&mut vm, program).unwrap().to_string(), "[]");
        assert_eq!(
            run(&mut vm, "z.next()").unwrap_err(),
            "integer division by zero"
        );
        assert_eq!(run(&mut vm, "seen").unwrap().to_string(), "[0]");
        assert!(
            run(&mut vm, "z.next()")
                .unwrap_err()
                .contains("argument 3 is longer")
        );
        assert_eq!(run(&mut vm, "seen").unwrap().to_string(), "[0, 4]");
    }
}

#[test]
fn nested_sources_can_call_back_but_an_active_zip_rejects_reentry() {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let source = r#"
let callback:any=|| ()
class Source {}
impl Iterator<int> for Source {
    fn next()->Option<int> { callback(); Some(40) }
}
let z=zip(range(4),Source(),range(2),strict:true)
callback=|| z.next()
z.next()
"#;
        assert!(
            run(&mut vm, source)
                .unwrap_err()
                .contains("already advancing")
        );
        let next = run(&mut vm, "callback=|| (); z.next()").unwrap();
        assert_eq!(next.to_string(), "Some((1, 40, 0))");
    }
}

#[test]
fn cycle_collection_visits_every_zip_source_and_keeps_externally_rooted_rows_live() {
    let mut vm = Interpreter::default();
    let iter = run(
        &mut vm,
        r#"
fn make()->any {
    let rows:any=()
    rows=zip(range(100),range(100),(i for i in range(100)),strict:true)
    rows
}
make()
"#,
    )
    .unwrap();
    let Value::Iterator(handle) = &iter else {
        panic!()
    };
    let weak = Rc::downgrade(handle);
    for _ in 0..5 {
        vm.collect_garbage();
        assert!(vm.callback_context().advance(&iter).unwrap().is_some());
    }
    drop(iter);
    vm.collect_garbage();
    assert!(weak.upgrade().is_none());
}

// This host deliberately reuses a native mutable array for every item.
#[derive(Clone)]
struct Shared(Rc<RefCell<Vec<Value>>>);
impl ForeignValue for Shared {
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
        "shared".into()
    }
    fn iter(&self) -> Result<Rc<dyn ForeignValue>, String> {
        Ok(Rc::new(self.clone()))
    }
    fn next(&self) -> Result<Option<Value>, String> {
        let mut data = self.0.borrow_mut();
        let Value::Int(n) = &mut data[0] else {
            panic!()
        };
        *n += 1;
        Ok(Some(Value::Array(self.0.clone())))
    }
}

#[test]
fn zip_snapshots_host_native_children_before_the_next_pull_and_keeps_references_live() {
    for count in [2, 3] {
        let mut vm = Interpreter::default();
        let data = Value::Foreign(Rc::new(Shared(Rc::new(RefCell::new(vec![Value::Int(0)])))));
        let zip = run(&mut vm, "zip").unwrap();
        let rows = vm
            .call_value(zip, CallArgs::positional(vec![data; count]))
            .unwrap();
        let first = vm.callback_context().advance(&rows).unwrap().unwrap();
        vm.callback_context().advance(&rows).unwrap().unwrap();
        assert_eq!(
            first.to_string(),
            if count == 2 {
                "([1], [2])"
            } else {
                "([1], [2], [3])"
            }
        );
    }
    check(
        r#"
let n=3
let rows=zip([&n],["x"],[true],strict:true)
for (p,label,ok) in rows { if ok { *p=5 } }
n
"#,
        "5",
    );
}

#[test]
fn short_consumers_do_not_validate_lengths_and_invalid_calls_do_not_pull() {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        run(&mut vm, "let c=range(7); let alias:any=zip").unwrap();
        for (code, reason) in [
            ("alias(c,strict:1)", "expected bool"),
            ("alias(c,unknown:true)", "unknown named"),
            ("alias(c,true)", "not iterable"),
        ] {
            assert!(run(&mut vm, code).unwrap_err().contains(reason));
        }
        assert_eq!(
            run(
                &mut vm,
                "for row in zip(c,range(1),strict:true) { break }; c.next()"
            )
            .unwrap()
            .to_string(),
            "Some(1)"
        );
    }
}

#[test]
fn a_zip_row_adds_one_nesting_level_even_in_the_two_input_fast_path() {
    for suffix in ["", ", strict:true", ", range(1)"] {
        let mut vm = Interpreter::default();
        let text = format!(
            "let data:any=0; for i in range(96) {{ data=[data] }}; let z=zip((data for i in range(1)),range(1){suffix}); z.next()"
        );
        assert!(run(&mut vm, &text).unwrap_err().contains("nesting limit"));
    }
}
