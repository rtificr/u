//! Inferred storage must retain the callable itself. Only an explicit
//! fn(...) contract projects a value onto a fixed positional interface.
use std::{collections::HashMap, rc::Rc};
use u_runtime::{Engine, Interpreter, Value, foreign::CallArgs};
use u_syntax::ParameterKind;

const FILE: &str = "callable-storage.u";
const ENGINES: [Engine; 2] = [Engine::Interpreter, Engine::Auto];

fn run(vm: &mut Interpreter, text: &str) -> Result<Value, String> {
    let ast = u_syntax::parse(FILE, text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    vm.run(&ast, FILE, text).map_err(|err| err.message)
}

fn check(text: &str, expected: &str) {
    let ast = u_syntax::parse(FILE, text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let graph = u_types::analyze(&ast, FILE, text, &[], &HashMap::new());
    for checked in [false, true] {
        if checked {
            assert!(graph.errors.is_empty(), "{:?}\n{text}", graph.errors);
        }
        for engine in ENGINES {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            if checked {
                vm.set_expression_types(HashMap::from([(FILE.into(), graph.expr_types.clone())]));
                vm.set_argument_types(HashMap::from([(FILE.into(), graph.argument_types.clone())]));
                vm.set_call_contracts(HashMap::from([(FILE.into(), graph.call_contracts.clone())]));
            }
            let output = vm
                .run(&ast, FILE, text)
                .unwrap_or_else(|e| panic!("{engine:?}, checked={checked}: {e}\n{text}"));
            assert_eq!(
                output.to_string(),
                expected,
                "{engine:?}, checked={checked}\n{text}"
            );
        }
    }
}

#[test]
fn nested_values_keep_labels_and_evaluate_defaults_only_on_demand() {
    check(
        r#"
let calls=0
fn count()->int { calls++; calls }
fn offset(x:int,by:int=count())->int: x+by
fn weight(x:int,/,*,scale:int=2)->int: x*scale
fn title(*,name:str)->str: name
let rows=[(offset,weight,title)]
let pipeline={"train":rows[0]}
let add,multiply,describe=pipeline["train"]
let before=calls
(before,add(3),add(x:4,by:20),add(x:7),multiply(6),multiply(7,scale:3),describe(name:"ok"),calls)
"#,
        "(0, 4, 24, 9, 12, 21, ok, 2)",
    );
}

#[test]
fn iteration_and_spreads_keep_variadic_positional_and_keyword_slots() {
    check(
        r#"
fn combine(base:int,/,*items:int,scale:int=1,**features:int)->int {
    (base+sum(items)+sum(features.values()))*scale
}
let stages=[combine]
let apply=next(iter(stages))
let operands=[2,3]
let opts={"scale":2,"extra":5}
let results=[stage(1,2,3,extra:4) for stage in stages]
(apply(7),apply(1,...operands,...:opts),apply(2,base:3,items:5),results)
"#,
        "(7, 22, 10, [10])",
    );
}

#[test]
fn stored_generics_instantiate_per_call_and_bound_methods_keep_the_live_receiver() {
    check(
        r#"
fn repeat<T>(x:T,y:T=x)->(T,T): (x,y)
class Model {
    let factor=2
    fn predict(x:int,*,scale:int=self.factor)->int: x*scale
}
let m=Model()
let functions=(repeat,m.predict)
let pair,predict=functions
let ints:(int,int)=pair(3)
let words:(str,str)=pair(x:"a",y:"b")
m.factor=9
(ints,words,predict(5),predict(x:4,scale:2))
"#,
        "((3, 3), (a, b), 45, 8)",
    );
}

#[test]
fn stored_prelude_functions_keep_optional_arguments_and_keyword_controls() {
    check(
        r#"
let functions=(range,zip,sorted,sum,map,iter,next)
let indices,combine,order,total,transform,open,take=functions
let source=combine(indices(3),[9,8,7],strict:true)
let first=take(source)
let ordered=order([3,5,4],reverse:true)
let scores=transform(|x:int| x*2,open(ordered),strict:true)
(first,collect(source),ordered,total(scores,start:1),take(scores,0))
"#,
        "((0, 9), [(1, 8), (2, 7)], [5, 4, 3], 25, 0)",
    );
}

#[test]
fn compatible_mutations_retain_default_calling_conventions_and_cursor_snapshots() {
    check(
        r#"
fn add(x:int,*,by:int=1)->int: x+by
fn multiply(x:int,*,by:int=2)->int: x*by
let stages=[add]
let old=iter(stages)
stages[0]=multiply
stages.append(add)
let registry={"main":add}
registry["main"]=multiply
registry["other"]=add
let previous=next(old)
(previous(x:5),stages[0](5),stages[1](x:7),registry["main"](3,by:4),registry["other"](3))
"#,
        "(6, 10, 8, 12, 4)",
    );
}

#[test]
fn mixed_choices_accept_calls_shared_by_all_candidates() {
    check(
        r#"
fn shift(x:int,by:int=2)->int: x+by
fn scale(x:int,by:int)->int: x*by
let layers=[shift,scale]
let seq=iter(layers)
let per_layer=[layer(3,by:4) for layer in layers]
(per_layer,next(seq)(5,3),next(seq)(5,3))
"#,
        "([7, 12], 8, 15)",
    );
}

#[test]
fn explicit_collection_annotations_project_only_the_declared_arity() {
    check(
        r#"
fn affix(x:int,*,offset:int=10)->int: x+offset
fn total(*xs:int)->int: sum(xs)
fn identity<T>(x:T)->T: x
let steps:[fn(int)->int]=[affix,total,identity]
let table:dict<str,fn(int)->int>={"one":steps[0]}
let calls:(fn(int,int)->int,fn(str)->str)=(total,identity)
let add,text=calls
let first=next(iter(steps))
(first(3),steps[1](4),steps[2](7),table["one"](6),add(3,4),text("y"),affix(x:1,offset:3))
"#,
        "(13, 4, 7, 16, 7, y, 4)",
    );
}

#[test]
fn a_fixed_projection_checks_inputs_before_invocation_and_the_result_afterwards() {
    check(
        r#"
let calls=0
fn predict(x:int)->any { calls++; "wrong" }
let dynamic:any=predict
let stages:[fn(int)->int]=[dynamic]
let selected=next(iter(stages))
let invalid:any="bad"
let bad_input=try { selected(invalid); false } except as err { err.contains("expected int") }
let before=calls
let bad_result=try { selected(2); false } except as err { err.contains("expected int") }
(bad_input,before,bad_result,calls)
"#,
        "(true, 0, true, 1)",
    );
}

#[test]
fn runtime_introspection_distinguishes_original_values_from_fixed_projections() {
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let value = run(
            &mut vm,
            r#"
fn score(x:int,/,*values:int,weight:int=2,**options:int)->int {
    x*weight+sum(values)+sum(options.values())
}
let slots={"score":score}
let selected=next(iter([slots["score"]]))
let fixed:fn(int)->int=selected
(score,selected,fixed)
"#,
        )
        .unwrap();
        let Value::Tuple(items) = value else {
            panic!("missing callbacks")
        };
        let [Value::Function(a), Value::Function(b), fixed] = items.as_slice() else {
            panic!("original inferred callbacks were wrapped")
        };
        assert!(Rc::ptr_eq(a, b));
        let raw = items[1].callable_signature().unwrap();
        assert_eq!(raw.name, "score");
        assert_eq!(raw.params[2], ("weight".into(), "int".into(), true));
        use ParameterKind::*;
        assert_eq!(
            raw.specs.iter().map(|slot| slot.kind).collect::<Vec<_>>(),
            [PositionalOnly, VarPositional, KeywordOnly, VarKeyword]
        );
        let projected = fixed.callable_signature().unwrap();
        assert_eq!(projected.params, [(String::new(), "int".into(), false)]);
        assert_eq!(projected.specs[0].kind, PositionalOnly);
        let mut args = CallArgs::positional([Value::Int(5)]);
        args.named.insert("weight".into(), Value::Int(7));
        assert_eq!(
            vm.call_value(items[1].clone(), args.clone())
                .unwrap()
                .to_string(),
            "35"
        );
        let err = vm.call_value(fixed.clone(), args).unwrap_err();
        assert!(err.contains("unknown named argument"), "{err}");
        assert_eq!(
            vm.call_value(fixed.clone(), CallArgs::positional([Value::Int(5)]))
                .unwrap()
                .to_string(),
            "10"
        );
    }
}

#[test]
fn explicit_stores_reject_unusable_dynamic_callbacks_before_mutation_or_defaults() {
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        run(
            &mut vm,
            r#"
let hits=0
fn mark()->int {hits++; 1}
fn add(x:int,*,by:int=mark())->int: x+by
fn scale(x:int)->int: x*7
fn missing(x:int,*,by:int)->int: x+by
let wrong:any=missing
let stages:[fn(int)->int]=[add]
let registry:dict<str,fn(int)->int>={"x":add}
let source:any=iter([add,wrong,add])
let typed:Iterator<fn(int)->int>=source
"#,
        )
        .unwrap();
        for expr in [
            "stages[0]=wrong",
            "stages.append(wrong)",
            "stages.extend([scale,wrong])",
            r#"registry["x"]=wrong"#,
            r#"registry.update({"x":scale,"bad":wrong})"#,
            "let bad:(int,fn(int)->int)=(1,wrong)",
        ] {
            let err = run(&mut vm, expr).unwrap_err();
            assert!(
                err.contains("cannot accept 1 positional argument"),
                "{expr}: {err}"
            );
        }
        assert_eq!(
            run(&mut vm, "(hits,stages.len(),registry.len())")
                .unwrap()
                .to_string(),
            "(0, 1, 1)"
        );
        assert_eq!(run(&mut vm, "next(typed)(4)").unwrap().to_string(), "5");
        let err = run(&mut vm, "next(typed)").unwrap_err();
        assert!(err.contains("cannot accept 1 positional argument"), "{err}");
        assert_eq!(
            run(
                &mut vm,
                r#"(next(typed)(5),stages[0](6),registry["x"](7),hits)"#
            )
            .unwrap()
            .to_string(),
            "(6, 7, 8, 4)"
        );
    }
}

#[test]
fn unchecked_inferred_storage_remains_dynamic_until_the_actual_call() {
    let text = r#"
let hits=0
fn add(x:int,*,by:int=2)->int: x+by
fn missing(x:int,*,by:int)->int { hits++; x+by }
let pipeline=[add]
let table={"old":add}
pipeline[0]=missing
table["old"]=missing
"#;
    let ast = u_syntax::parse(FILE, text).unwrap();
    let graph = u_types::analyze(&ast, FILE, text, &[], &HashMap::new());
    for write in ["pipeline[0]=missing", r#"table["old"]=missing"#] {
        let start = text.find(write).unwrap();
        assert!(
            graph
                .errors
                .iter()
                .any(|error| (start..start + write.len()).contains(&error.span.offset())),
            "checked write {write} must preserve the optional keyword: {:?}",
            graph.errors
        );
    }
    // Embedders can run an AST with no checked graph. No explicit fn
    // contract was requested, so the actual call still owns the error.
    let mut vm = Interpreter::default();
    vm.run(&ast, FILE, text).unwrap();
    let err = run(&mut vm, "pipeline[0](4)").unwrap_err();
    assert_eq!(err, "missing required keyword-only argument `by`");
    assert_eq!(
        run(
            &mut vm,
            r#"(hits,table["old"](2,by:6),pipeline[0](5,by:7),hits)"#
        )
        .unwrap()
        .to_string(),
        "(0, 8, 12, 2)"
    );
}

#[test]
fn composing_checked_callbacks_keeps_order_without_growing_the_call_stack() {
    check(
        r#"
let calls = 0
fn add(x:int) -> int {
    calls++
    x + 1
}
fn arguments(f:fn(int)->any) -> any: f
fn results(f:fn(any)->int) -> any: f
let h:any = add
for i in range(128) {
    h = arguments(results(h))
}
let output = h(40)
(output, calls)
"#,
        "(41, 1)",
    );

    // Widening the argument before its inner int check prevents the call.
    // Widening the result before its outer int check happens after the call.
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        run(
            &mut vm,
            r#"
let calls=0
fn passthrough(x:any)->any { calls++; x }
fn widenArg(f:fn(float)->any)->any:f
fn widenResult(f:fn(any)->float)->any:f
fn requireInt(f:fn(int)->int)->any:f
let before = widenArg(requireInt(passthrough))
let after = requireInt(widenResult(passthrough))
"#,
        )
        .unwrap();
        for (call, count) in [("before(1)", "0"), ("after(1)", "1")] {
            let error = run(&mut vm, call).unwrap_err();
            assert_eq!(error, "expected int, found float");
            assert_eq!(run(&mut vm, "calls").unwrap().to_string(), count);
        }
    }
}

#[test]
fn deep_iterator_views_retain_aliases_and_drop_without_recursive_pulls() {
    check(
        r#"
fn left(xs:Iterator<(int,any)>)->any: xs
fn right(xs:Iterator<(any,int)>)->any: xs
let base = iter([(1,2),(3,4),(5,6),(7,8)])
let view:any = base
for i in range(320) { view = left(right(view)) }
let middle = view
for i in range(320) { view = left(right(view)) }
let first = next(view)
let second = next(middle)
let third = next(base)
# Leave a deep chain unexhausted and keep the original cursor alive.
view = ()
middle = ()
(first, second, third, next(base))
"#,
        "((1, 2), (3, 4), (5, 6), (7, 8))",
    );
}

#[test]
fn by_value_arguments_isolate_shared_children_before_the_next_argument() {
    check(
        r#"
let rows = [[10]]
fn later() -> int { rows[0].push(20); 0 }
fn edit(x: [[int]], after: int = 0) -> int { x[0].push(30); x[0].len() + after }
fn edit_default(x: [[int]] = rows.shallow_copy()) { x[0].push(40) }
fn edit_tuple(x: ([[int]], int)) { x[0][0].push(50) }
fn edit_ref(x: &[[int]]) { x[0].push(60) }
let seen = edit(rows.shallow_copy(), later())
let fresh = rows.shallow_copy()
edit(fresh)
edit(x: rows.shallow_copy())
edit_default()
edit_tuple((rows.shallow_copy(), 0))
let pointer: fn([[int]], int) -> int = edit
pointer(rows.shallow_copy(), 0)
edit_ref(&rows)
(seen, fresh, rows)
"#,
        "(2, [[10, 20, 60]], [[10, 20, 60]])",
    );
}

#[test]
fn spread_and_variadic_calls_copy_values_and_preserve_explicit_references() {
    check(
        r#"
let rows = [[1]]
fn edit(x: any) { x[0].push(2) }
fn positional(*items: [[int]]) { items[0][0].push(3) }
fn named(**items: [[int]]) { items["one"][0].push(4) }
edit(...(rows.shallow_copy(),))
edit(...[rows.shallow_copy()])
edit(...(rows.shallow_copy() for n in [1]))
edit(...:{"x": rows.shallow_copy()})
positional(rows.shallow_copy())
named(one: rows.shallow_copy())
edit(...(&rows,))
rows
"#,
        "[[1, 2]]",
    );
}

#[test]
fn bound_methods_constructors_and_native_collection_arguments_are_value_boundaries() {
    check(
        r#"
let data = {"x": [1]}
class Observer {
    fn init(x: any) { x["x"].push(2) }
    fn edit(x: any) { x["x"].push(3) }
}
let o = Observer(data.shallow_copy())
o.edit(data.shallow_copy())
let edit = o.edit
edit(data.shallow_copy())
let rows = []
rows.push(data.shallow_copy())
let add = rows.push
add(data.shallow_copy())
let by_key = {}
by_key.insert(0, data.shallow_copy())
rows[0]["x"].push(4)
rows[1]["x"].push(5)
by_key[0]["x"].push(6)
(data["x"], rows[0]["x"], rows[1]["x"], by_key[0]["x"])
"#,
        "([1], [1, 4], [1, 5], [1, 6])",
    );
}
