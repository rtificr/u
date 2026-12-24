//! Whole-program helper calls. Forced bytecode prevents automatic fallback
//! from hiding an unsupported program or stale stack state.
use std::collections::HashMap;
use u_runtime::{Engine, Interpreter, RuntimeError, Value};

const FILE: &str = "calls.u";

fn parity(text: &str, verify: impl Fn(&mut Interpreter, Result<Value, RuntimeError>)) {
    let program = u_syntax::parse(FILE, text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    let info = u_types::analyze(&program, FILE, text, &[], &HashMap::new());
    assert!(info.errors.is_empty(), "{text}\n{:?}", info.errors);
    for checked in [false, true] {
        let run = |engine| {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            if checked {
                vm.set_expression_types(HashMap::from([(FILE.into(), info.expr_types.clone())]));
                vm.set_argument_types(HashMap::from([(FILE.into(), info.argument_types.clone())]));
                vm.set_call_contracts(HashMap::from([(FILE.into(), info.call_contracts.clone())]));
            }
            let result = vm.run(&program, FILE, text);
            (vm, result)
        };
        let (_, expected) = run(Engine::Interpreter);
        for engine in [Engine::Bytecode, Engine::Auto] {
            let (mut vm, actual) = run(engine);
            match (&expected, &actual) {
                (Ok(Value::Int(a)), Ok(Value::Int(b))) => assert_eq!(a, b),
                (Ok(Value::Float(a)), Ok(Value::Float(b))) => assert_eq!(a.to_bits(), b.to_bits()),
                (Ok(Value::Bool(a)), Ok(Value::Bool(b))) => assert_eq!(a, b),
                (Ok(Value::Unit), Ok(Value::Unit)) => (),
                (Err(a), Err(b)) => {
                    assert_eq!(a.message, b.message, "{engine:?} {checked} {text}");
                    assert_eq!(a.src.name(), b.src.name());
                    assert_eq!(a.span, b.span, "{engine:?} {checked} {text}");
                    assert_eq!(a.trace.len(), b.trace.len(), "{engine:?} {checked} {text}");
                    for (x, y) in a.trace.iter().zip(&b.trace) {
                        assert_eq!(x.src.name(), y.src.name());
                        assert_eq!(x.description, y.description);
                        assert_eq!(x.span, y.span, "{text}");
                    }
                }
                _ => panic!("{engine:?} {checked} {text}\n{expected:?} vs {actual:?}"),
            }
            verify(&mut vm, actual);
        }
    }
}

fn check(text: &str, expected: &str) {
    parity(text, |_, result| {
        assert_eq!(result.unwrap().to_string(), expected, "{text}");
    });
}

fn read(vm: &mut Interpreter, expr: &str) -> String {
    let ast = u_syntax::parse("after.u", expr).unwrap();
    vm.run(&ast, "after.u", expr).unwrap().to_string()
}

#[test]
fn literal_local_and_global_inputs_are_checked_and_reread() {
    check(
        r#"
let offset = 1
fn scale(x: float, k: float, b: float) -> float: x * k + b
fn batch() -> float {
    let total: float = 0
    for i in range(5) {
        total = total + scale(i, 2, offset)
        offset++
    }
    total
}
batch()
"#,
        "35",
    );
    check("fn half(n: float) -> float: n / 2\nhalf(3)", "1.5");
    check("fn widen(n: int) -> float: n\nwiden(3) / 2", "1.5");
    check("fn discard(n: int) { n * n }\ndiscard(9)", "()");
    check("fn sign(n: float) -> float: -n\nsign(0)", "-0");
}

#[test]
fn jumps_into_the_argument_sequence_keep_earlier_values() {
    check(
        r#"
fn combine(x: int, y: int, z: int) -> int: x * 100 + y * 10 + z
fn pick(flag: bool) -> int: combine(if flag: 7 else: 2, 4, 3)
pick(true) - pick(false)
"#,
        "500",
    );
    check(
        r#"
let i = 0
fn pair(a: int, b: int) -> int: a * 10 + b
let result = pair(i++, i)
result * 10 + i
"#,
        "11",
    );
    check(
        r#"
let i = 0
fn digits(a: int, b: int, c: int, d: int) -> int: a*1000 + b*100 + c*10 + d
let result = digits(i++, i++, 3, i)
result * 10 + i
"#,
        "1322",
    );
}

#[test]
fn computed_arguments_and_both_arms_use_their_own_frame_and_contracts() {
    check(
        r#"
fn half(x: float) -> float: if x < 0: 0 else: x / 2
fn sum(n: int) -> float: if n == 0: 1 else: sum(n - 1) + half(n + 1)
sum(3)
"#,
        "5.5",
    );
    check(
        r#"
fn count(n: int) -> int {
    if n <= 0 { return 1 }
    count(n - 1) + count(n - 2)
}
fn bump(x: int) -> int { x += 1; x }
let total = 0
for i in range(3) { total += bump(count(i) + i) }
total
"#,
        "12",
    );
    check(
        r#"
fn choose(n: int) -> float: if n > 0: n else: n * 2
(choose(3) + choose(0)) / 2
"#,
        "1.5",
    );
}

#[test]
fn a_failed_parameter_never_enters_the_callee_or_replays_prior_effects() {
    parity(
        r#"
let visits = 0
fn marked(n: int) -> int { visits += 100; n }
fn invoke(x: any) -> int { visits++; marked(x + 1) }
invoke(0.5)
"#,
        |vm, result| {
            assert!(result.unwrap_err().message.contains("expected int"));
            assert_eq!(read(vm, "visits"), "1");
        },
    );
    parity(
        r#"
let visits = 0
let bad: any = false
fn ignore(x: int, y: int) -> int: y
ignore(bad, visits++)
"#,
        |vm, result| {
            assert!(result.unwrap_err().message.contains("expected int"));
            assert_eq!(read(vm, "visits"), "1");
        },
    );
}

#[test]
fn guarded_store_misses_preserve_prior_writes_and_fall_back_before_commit() {
    parity(
        r#"
let total = 9223372036854775804
fn step(n: int) -> int: n + 1
for i in range(4) { total = total + step(i) }
"#,
        |vm, result| {
            assert!(result.unwrap_err().message.contains("overflow"));
            assert_eq!(read(vm, "total"), "9223372036854775807");
        },
    );
    parity(
        r#"
let total = 0
let value: any = 2
fn twice(n: int) -> int: n * 2
for i in range(3) { total = total + twice(value); value = false }
"#,
        |vm, result| {
            assert!(result.unwrap_err().message.contains("expected int"));
            assert_eq!(read(vm, "total"), "4");
        },
    );
    check(
        r#"
let a = 3
let result: float = 0
fn twice(n: int) -> int: n * 2
result = a + twice(2)
result / 2
"#,
        "3.5",
    );
}

#[test]
fn guard_misses_preserve_the_failing_expression_and_call_trace() {
    for source in [
        "let b: any = false\nfn first(a: int, b: int) -> int: a\nfirst(3, b)",
        "fn twice(x: any) -> int: x + x\ntwice(1.5)",
        "fn div(x: int, y: int) -> int: x / y\ndiv(4, 0)",
        "fn big(x: int) -> int: x + 1\nbig(9223372036854775807)",
        "fn inner(x: int) -> int: 9 / x\nfn outer(n: int) -> int: inner(n) + 1\nouter(0)",
        "let bad: any = true\nfn fail(n: int) -> int: if n == 0: bad else: fail(n - 1)\nfail(5)",
        "fn deep(n: int) -> int: if n <= 0: 1 else: deep(n - 1) + 1\ndeep(99)",
        "fn shift(x: int, n: int) -> int: x << n\nshift(1, 64)",
        "fn id(x: int) -> int: x\nfn chain(n: int) -> int: if n <= 0: 0 else: id(n) + chain(n - 1)\nchain(99)",
    ] {
        parity(source, |_, result| assert!(result.is_err(), "{source}"));
    }
}

#[test]
fn fixed_labels_map_completed_operands_instead_of_reordering_evaluation() {
    check(
        r#"
let i = 1
fn digits(x:int, y:int, z:int)->int: 100*x + 10*y + z
let a = digits(z:i++, x:i++, y:i++)
let b = digits(i++, z:i++, y:7)
let c = digits(y:9, z:i, x:8)
assert(i == 6 && a == 231 && b == 475)
c
"#,
        "896",
    );
    check(
        r#"
fn digits(x:int, /, y:int, *, z:int)->int: 100*x + 10*y + z
fn compose(a:int, *, b:int, c:int)->int: digits(b, z:a, y:c)
let a = compose(2, c:1, b:3)
let total = 0
for n in range(4) {
    total += digits(n, z:if n==2 { continue } else { n }, y:1)
}
assert(total == 434)
a
"#,
        "312",
    );
}

#[test]
fn recursive_and_inlined_calls_share_the_same_named_binding() {
    check(
        r#"
fn scale(x:float, /, *, factor:float, bias:float)->float: x*factor+bias
fn apply(x:float, offset:float)->float: scale(x,bias:offset,factor:2)
fn work(n:int, *, value:float)->float {
    if n == 0 { return value }
    work(value:apply(offset:n, x:value), n:n-1)
}
work(value:0, n:4)
"#,
        "49",
    );
}

#[test]
fn failed_labeled_conversions_blame_the_original_operand_after_all_effects() {
    for body in ["x + y + z", "if z > 4 { x + y } else { z }"] {
        let text = format!(
            r#"
let i = 0
let bad:any = false
fn take(x:int, y:int, z:int)->int: {body}
take(z:i++, y:i++, x:bad)
"#
        );
        parity(&text, |vm, result| {
            let err = result.unwrap_err();
            assert!(err.message.contains("expected int"), "{err}");
            assert_eq!(err.span.offset(), text.rfind("bad").unwrap());
            assert_eq!(err.span.len(), 3);
            assert_eq!(read(vm, "i"), "2");
        });
    }
}

#[test]
fn incompatible_labels_or_calling_modes_decline_before_any_publication() {
    for call in [
        "digits(x:1, y:2, z:3)",
        "digits(1,2,3)",
        "digits(1,w:2,z:3)",
        "digits(1,2,y:3)",
        "digits(1,z:3)",
        "digits(1,...[2],z:3)",
    ] {
        let text = format!(
            "let started = true\nfn digits(x:int, /, y:int, *, z:int)->int: 100*x+10*y+z\n{call}"
        );
        let ast = u_syntax::parse(FILE, &text).unwrap();
        let mut vm = Interpreter::default();
        vm.set_engine(Engine::Bytecode);
        assert!(
            vm.run(&ast, FILE, &text)
                .unwrap_err()
                .message
                .contains("requires the interpreter"),
            "{call}"
        );
        vm.set_engine(Engine::Interpreter);
        let after = u_syntax::parse(FILE, "started").unwrap();
        assert!(vm.run(&after, FILE, "started").is_err());
    }
}
