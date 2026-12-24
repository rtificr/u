//! A library-facing caller keeps the interpreter and can call a closed
//! arithmetic helper. Check both the accelerated result and the miss paths.
use std::{any::Any, cell::Cell, rc::Rc};
use u_runtime::{
    Engine, Interpreter, RuntimeError, Value,
    foreign::{CallArgs, ForeignValue},
};

fn run(vm: &mut Interpreter, source: &str) -> Result<Value, RuntimeError> {
    let program = u_syntax::parse("mixed.u", source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    vm.run(&program, "mixed.u", source)
}

#[test]
fn mixed_scripts_use_real_captures_and_call_semantics() {
    let source = r#"
let samples = [2, 3, 4]
let delta = 1
fn affine(x: float, weight: float, bias: float) -> float { x * weight + bias }
fn shift(x: int) -> int { x + delta }
fn dynamic(x: int = 5) -> int { x * 2 }
fn choose(x: int, y: int) -> int { 10*x + y }
let first = shift(samples[0])
delta = 8
let a = affine(samples[1], 2, 0.5)
let b = affine(weight: 2, bias: 1, x: samples[0])
let c = choose(delta++, delta++)
(first, shift(samples[2]), dynamic(), a, b, c, delta)
"#;
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        assert_eq!(
            run(&mut vm, source).unwrap().to_string(),
            "(3, 14, 10, 6.5, 5, 89, 10)"
        );
        let callable = run(&mut vm, "affine").unwrap();
        for next in [Engine::Auto, Engine::Interpreter, Engine::Auto] {
            vm.set_engine(next);
            let args = [Value::Int(7), Value::Int(2), Value::Int(1)];
            let value = vm
                .call_value(callable.clone(), CallArgs::positional(args))
                .unwrap();
            assert!(matches!(value, Value::Float(n) if n == 15.0));
        }
    }
    let mut vm = Interpreter::default();
    vm.set_engine(Engine::Bytecode);
    assert!(
        run(&mut vm, source)
            .unwrap_err()
            .message
            .contains("requires the interpreter")
    );
    assert!(
        run(&mut vm, "delta")
            .unwrap_err()
            .message
            .contains("unknown variable")
    );
}

#[test]
fn checked_failures_in_cached_arithmetic_preserve_trace_and_prior_effects() {
    for (formula, call) in [
        ("a / b", "calc(2, 0)"),
        ("a * b", "calc(9223372036854775807, 2)"),
        ("a ** b", "calc(2, -1)"),
        ("a + b", "calc(1, true)"),
        ("a < b", "calc(1, 2)"),
    ] {
        let source = format!(
            r#"
let state = [0]
fn calc(a: int, b: int) -> int: {formula}
fn invoke() -> int {{ state[0] += 1; {call} }}
invoke()
"#
        );
        let mut expected = None;
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let error = run(&mut vm, &source).unwrap_err();
            let trace: Vec<_> = error
                .trace
                .iter()
                .map(|site| (site.description.clone(), site.span))
                .collect();
            assert!(!trace.is_empty());
            let record = (error.message, error.span, trace);
            assert_eq!(
                expected.get_or_insert_with(|| record.clone()),
                &record,
                "{source}"
            );
            assert_eq!(run(&mut vm, "state[0]").unwrap().to_string(), "1");
        }
    }
}

struct ForeignInt(Cell<usize>);
impl ForeignValue for ForeignInt {
    fn primitive(&self) -> Option<Value> {
        self.0.set(self.0.get() + 1);
        Some(Value::Int(21))
    }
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
        "foreign int".into()
    }
}

#[test]
fn cached_callables_do_not_convert_foreign_arguments_speculatively() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let function = run(&mut vm, "fn twice(n: int) -> int: 2 * n\ntwice(7)\ntwice").unwrap();
        let foreign = Rc::new(ForeignInt(Cell::new(0)));
        let args = CallArgs::positional([Value::Foreign(foreign.clone())]);
        assert_eq!(
            vm.call_value(function.clone(), args).unwrap().to_string(),
            "42"
        );
        assert_eq!(foreign.0.get(), 1);
        let mut named = CallArgs::default();
        named
            .named
            .insert("n".into(), Value::Foreign(foreign.clone()));
        assert_eq!(vm.call_value(function, named).unwrap().to_string(), "42");
        assert_eq!(foreign.0.get(), 2);
    }
}

#[test]
fn named_scalar_calls_bind_after_all_operands_run_in_source_order() {
    let source = r#"
fn encode(x:int,y:int,z:int)->int: x*100 + y*10 + z
let i=1
let a=encode(z:i++, x:i++, y:i++)
let b=encode(i++, z:i++, y:i++)
let c=encode(...:{"y":8,"x":7,"z":9})
(a,b,c,i)
"#;
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        assert_eq!(
            run(&mut vm, source).unwrap().to_string(),
            "(231, 465, 789, 7)"
        );
    }
}

#[test]
fn named_misses_retain_diagnostics_operand_sites_and_effects() {
    for call in [
        "divide(i++, x:i++)",
        "divide(wrong:i++, y:i++)",
        "divide(y:0, x:i++)",
        "divide(y:true, x:i++)",
        "divide(x:i++)",
    ] {
        let source = format!("let i=1\nfn divide(x:int,y:int)->int: x/y\ndivide(4,2)\n{call}");
        let mut expected = None;
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let error = run(&mut vm, &source).unwrap_err();
            let trace = error
                .trace
                .into_iter()
                .map(|site| (site.description, site.span))
                .collect::<Vec<_>>();
            let record = (
                error.message,
                error.span,
                trace,
                run(&mut vm, "i").unwrap().to_string(),
            );
            assert_eq!(
                expected.get_or_insert_with(|| record.clone()),
                &record,
                "{call}"
            );
        }
    }
}

#[test]
fn ordinary_method_calls_keep_distinct_frames_and_checked_conversions() {
    let source = r#"
class Scale {
    let bias:float=1.0
    fn shift(x:float, b:float=self.bias)->float: x/2+b
    fn reader(x:int)->any: || self.bias + x
}
let scale=Scale()
let first=scale.reader(1)
let second=scale.reader(2)
let shifted=scale.shift(3,2)
scale.bias=10.0
(shifted,scale.shift(3),first(),second())
"#;
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        assert_eq!(
            run(&mut vm, source).unwrap().to_string(),
            "(3.5, 11.5, 11, 12)"
        );
        let text = "scale.shift(3,true)";
        let error = run(&mut vm, text).unwrap_err();
        assert_eq!(error.message, "expected float, found bool");
        assert_eq!(error.span.offset(), text.find("true").unwrap());
    }
}

#[test]
fn an_unchecked_signature_cannot_skip_a_positional_only_slot() {
    let text = "fn pair(x:int, y:int)->int: 10*x+y\npair(x:1, y:2)";
    let mut ast = u_syntax::parse("slots.u", text).unwrap();
    let u_syntax::Stmt::Def { params, .. } = &mut ast.items[0] else {
        panic!("expected declaration");
    };
    params[1].kind = u_syntax::ParameterKind::PositionalOnly;
    let mut expected = None;
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let error = vm.run(&ast, "slots.u", text).unwrap_err();
        let record = (error.message, error.span);
        assert_eq!(expected.get_or_insert_with(|| record.clone()), &record);
    }
}

#[test]
fn dynamic_arithmetic_checks_current_values_after_a_scalar_call() {
    let text = r#"
fn twice(x:any)->any: x + x
fn echo(x:any, /, *, offset:int)->any: x + offset
let batch = [1, 2, 3]
assert(twice(x:2) == 4)
assert(twice("a") == "aa")
assert(twice(2.0) == 4.0)
assert(echo(5, offset:2) == 7)
let call:any = echo
let bad = try { call(x:1, offset:2); false } except { true }
assert(bad)
(twice("b"), collect(twice(x:n) for n in batch), echo(4, offset:1))
"#;
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        assert_eq!(
            run(&mut vm, text).unwrap().to_string(),
            "(bb, [2, 4, 6], 5)"
        );
    }
}

#[test]
fn scalar_methods_observe_current_receivers_fields_and_operand_order() {
    let source = r#"
class Base {
    let w:float=2
    fn score(n:float, /, b:float=1, *, delta:float=3)->float: n*self.w+b+delta
    fn adjust(n:float)->float { self.w += n; self.w }
    fn combine(n:float, b:float=self.adjust(n))->float: n*self.w+b
}
class Layer: Base {
    fn shifted(n:float)->float: super.score(n, delta:0)
}
let x=Layer()
let a=x.score
let old=x
x=Layer()
x.w=100
let before=a(3)
let after=a(old.adjust(1),delta:old.adjust(2))
let sampled=old.combine(1)
(before, after, sampled, x.score(1), old.shifted(2), old.w, a(2))
"#;
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        assert_eq!(
            run(&mut vm, source).unwrap().to_string(),
            "(10, 21, 12, 104, 13, 6, 16)"
        );
    }
}

#[test]
fn optional_arguments_do_not_hide_bad_calls_or_static_failures() {
    for call in [
        "layer.calc(i++, wrong:i++)",
        "layer.calc(i++, y:i++, z:i++)",
        "layer.calc(x:i++)",
        "layer.calc(i++, i++, i++)",
        "layer.calc(i++, y:true)",
        "layer.calc(1,0)",
        "layer.bad()",
        "layer.missing(1)",
        "scalar(a:i++)",
        "scalar(1, a:i++)",
        "scalar(1, 2, 3)",
    ] {
        let source = format!(
            r#"
class Layer {{
    let w:int=2
    fn calc(x:int=1, /, y:int=2, *, k:int=1)->float: self.w*x*k/y
    fn bad(x:int=true)->int: self.w*x
    fn missing(n:int)->int: n*self.absent
}}
let i=2
let layer=Layer()
fn scalar(a:int=1, /, b:int=2, *, c:int=3)->int: 100*a+10*b+c
assert(scalar(b:4)==143 && scalar(2,c:7)==227)
assert(layer.calc()==1 && layer.calc(y:1)==2)
{call}
"#
        );
        let mut expected = None;
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let error = run(&mut vm, &source).unwrap_err();
            let trace = error
                .trace
                .into_iter()
                .map(|site| (site.description, site.span))
                .collect::<Vec<_>>();
            let record = (
                error.message,
                error.span,
                trace,
                run(&mut vm, "i").unwrap().to_string(),
            );
            assert_eq!(
                expected.get_or_insert_with(|| record.clone()),
                &record,
                "{call}"
            );
        }
    }
}

#[test]
fn dynamic_fields_and_parameter_dependent_defaults_only_run_once() {
    let source = r#"
class Layer {
    let value:any=3
    fn add(other:any=1)->any: self.value+other
}
let calls=0
fn bump(x:int)->int {calls++;x+1}
fn total(x:int=2, y:int=bump(x))->int: x+y
let layer=Layer()
let a=layer.add
let warm=a()
layer.value="x"
let b=a("!")
layer.value=20
(warm, b, a(), total(), total(5), total(y:11), calls)
"#;
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        assert_eq!(
            run(&mut vm, source).unwrap().to_string(),
            "(4, x!, 21, 5, 11, 13, 2)"
        );
    }
}
