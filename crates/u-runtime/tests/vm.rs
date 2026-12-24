//! Differential tests. Forcing bytecode is important: an accidental compiler
//! rejection followed by automatic interpretation would hide a coverage gap.
use u_runtime::{Engine, Interpreter, RuntimeError, Value, foreign::CallArgs};

const ENGINES: [Engine; 3] = [Engine::Interpreter, Engine::Bytecode, Engine::Auto];

fn run(vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
    let program = u_syntax::parse("vm.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    vm.run(&program, "vm.u", text)
}

fn fresh(engine: Engine) -> Interpreter {
    let mut vm = Interpreter::default();
    vm.set_engine(engine);
    vm
}

fn check(text: &str, expected: &str) {
    for engine in ENGINES {
        let value =
            run(&mut fresh(engine), text).unwrap_or_else(|e| panic!("{engine:?}: {e:?}\n{text}"));
        assert_eq!(value.to_string(), expected, "{engine:?}: {text}");
    }
}

fn failure(vm: &mut Interpreter, text: &str) -> RuntimeError {
    run(vm, text).unwrap_err()
}

fn same_diagnostic(text: &str) {
    let expected = failure(&mut fresh(Engine::Interpreter), text);
    for engine in [Engine::Bytecode, Engine::Auto] {
        let actual = failure(&mut fresh(engine), text);
        assert_eq!(actual.message, expected.message, "{engine:?}: {text}");
        assert_eq!(actual.src.name(), expected.src.name());
        assert_eq!(actual.span, expected.span, "{engine:?}: {text}");
        assert_eq!(
            actual.trace.len(),
            expected.trace.len(),
            "{engine:?}: {text}"
        );
        for (actual, expected) in actual.trace.iter().zip(&expected.trace) {
            assert_eq!(
                actual.description, expected.description,
                "{engine:?}: {text}"
            );
            assert_eq!(actual.src.name(), expected.src.name());
            assert_eq!(actual.span, expected.span, "{engine:?}: {text}");
        }
    }
}

#[test]
fn typed_locals_shadow_without_aliasing_and_reinitialize_per_trip() {
    check(
        r#"
let n = 7
fn accumulate(n: int, weight: float) -> float {
    let sum: float = 0
    while n > 0 {
        let n = n + 1
        let v: float = n
        v = v / 2
        sum += v * weight
        n++
        if n > 100 { return -1 }
        n = 0
        break
    }
    for i in range(3) {
        let copy = i
        sum += copy++
        i = 99
    }
    sum + n
}
accumulate(4, 3) + n
"#,
        "21.5",
    );
    check(
        r#"
fn test() -> float {
    let a = 1.0
    let b: any = 1.0
    a = 3
    b = 3
    a / 2 + b / 2
}
test()
"#,
        "2.5",
    );
}

#[test]
fn loops_discard_partial_operands_and_unwind_nested_iterators() {
    check(
        r#"
let total = 0
for i in range(10, 0, -2) {
    for j in range(5) {
        total += if j == 0 { continue } else: j
        if j == 2 { break }
    }
    if i == 6 { break }
}
total
"#,
        "9",
    );
    check(
        r#"
fn first(n: int) -> int {
    for i in range(n) {
        for j in range(4) {
            1 + if j == 2 { return i + j } else: 9
        }
    }
    0
}
let total = 0
for k in range(5) {
    total += first(k)
}
total
"#,
        "8",
    );
    check(
        r#"
let total = 0
let i = 0
while i++ < 10 {
    if i % 2 == 0 { continue }
    if i > 7 { break }
    total += i
}
total
"#,
        "16",
    );
}

#[test]
fn recursive_activations_and_short_circuit_operands_stay_independent() {
    check(
        r#"
fn fib(n: int) -> int {
    if n <= 1: n
    else: fib(n - 1) + fib(n - 2)
}
let hits = 0
fn add(x: int) -> bool { hits += x; true }
let a = false && add(9)
let b = true || add(9)
let c = true && add(2)
let d = false || add(3)
assert(!a && b && c && d)
fib(12) + hits
"#,
        "149",
    );
    check(
        r#"
let n = 3
fn change() -> int { n = 10; 4 }
n += change()
n
"#,
        "7",
    );
    check("fn ignore() { 42 }\nignore()", "()");
}

#[test]
fn conditional_returns_keep_call_guards_partial_operands_and_effect_order() {
    check(
        r#"
let hits = 0
let i = 0
fn above(n: int) -> int {
    if n <= 0 { return 0 }
    hits++
    n
}
fn clamp(x: float) -> float: if 3 < x: 3 else: x
fn mark() -> bool { hits++; true }
fn guarded(n: int) -> int: if n > 0 && mark(): n else: 0
assert(100 + above(i++ - 1) + above(i++ + 2) == 103)
assert(above(4 + 2 - (1 + 1)) == 4 && hits == 2 && i == 2)
assert(clamp(3 + 1) / 2 == 1.5 && clamp(1 + 0) / 2 == 0.5)
assert(guarded(0 + 0) == 0 && guarded(1 + 0) == 1 && hits == 3)
fn unused(n: int) { if n > 0: n else: 0 }
unused(2 + 1)
"#,
        "()",
    );
    for text in [
        "fn bad(n: int) -> int: if n > 0: false else: n\nbad(1 + 1)",
        "fn bad(n: int) -> int: if n > 0: n else: false\nbad(1 - 1)",
        "fn bad(n: int) -> int: if n == 0: 1 else: n\nbad(1 == 1)",
        "fn bad(n: any) -> int: if n < 0: 1 else: 2\nbad(1 == 1)",
        "fn bad(n: int) -> int: if n + 1: 0 else: 1\nbad(9223372036854775806 + 1)",
        "fn bad(n: int) -> int: if n <= 0: n else: 1 / 0\nbad(1 + 1)",
        "fn deep(n: int) -> int: if n <= 0: 0 else: deep(n - 1)\ndeep(17 + 1)",
    ] {
        same_diagnostic(text);
    }
}

#[test]
fn conditional_entry_charges_depth_only_for_the_selected_arm() {
    // Four pending additions and 17 recursive steps put the last test at
    // depth 96. Reading n fits, but entering the operands of n + 1 doesn't.
    let near_limit = |leaf: &str| {
        format!("fn f(n:int)->int: if n>0: f(n-1) else {{return {leaf}}}\n0+(0+(0+(0+f(17+0))))")
    };
    check(&near_limit("n"), "0");
    same_diagnostic(&near_limit("n+1"));
}

#[test]
fn calls_keep_real_bindings_after_both_normal_and_error_exits() {
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let source = r#"
let total: int = 2
fn add(n: int) -> int { total += n; total }
let before = add(3)
add(4)
"#;
        assert_eq!(run(&mut vm, source).unwrap().to_string(), "9");
        let callable = run(&mut vm, "add").unwrap();
        let value = vm
            .call_value(callable, CallArgs::positional([Value::Int(8)]))
            .unwrap();
        assert_eq!(value.to_string(), "17");
        assert_eq!(
            run(&mut vm, "(before,total)").unwrap().to_string(),
            "(5, 17)"
        );

        let source = r#"
let saved = 1
fn fail() -> int {
    saved = 4
    saved += 1 / 0
    saved
}
fail()
"#;
        assert!(failure(&mut vm, source).message.contains("division"));
        assert_eq!(run(&mut vm, "saved").unwrap().to_string(), "4");
        let error = failure(&mut vm, "let saved = 1 / 0\nwhile false { 1 }");
        assert!(error.message.contains("duplicate binding"));
        assert_eq!(run(&mut vm, "saved").unwrap().to_string(), "4");
    }
}

#[test]
fn argument_evaluation_precedes_parameter_checks_and_body_entry() {
    let source = r#"
let hits = 0
fn accept(n: int, value: int) -> int { hits += 10; n }
accept(false, hits++)
"#;
    same_diagnostic(source);
    for engine in ENGINES {
        let mut vm = fresh(engine);
        failure(&mut vm, source);
        assert_eq!(run(&mut vm, "hits").unwrap().to_string(), "1");
    }
}

#[test]
fn errors_have_the_same_span_order_and_call_trace() {
    for source in [
        "fn outer() -> int: 1 / 0\nouter()",
        "fn inner() -> int: 1 / 0\nfn call() -> int: inner()\ncall()",
        "fn bad(n: int) -> int { return n > 2 }\nbad(8)",
        "fn bad() -> int: false\nbad()",
        "fn bad(a: float) -> float: a\nbad(true)",
        "fn bad() { let b: bool = 2 }\nbad()",
        "fn bad() { let b: bool = false; b = 1 }\nbad()",
        "if 1 { 2 }",
        "while false { 1 }\nlet b = true\nb++",
        "const n = 1\nif true { n = 1 / 0 }",
        "const n = 9223372036854775807\nif true { n++ }",
        "const n = 1\nif true { n++ }",
        "if true { -(-9223372036854775808) }",
        "if true { -9223372036854775808 / -1 }",
        "if true { -9223372036854775808 % -1 }",
        "if true { 2 ** -1 }",
        "if true { 2 ** 63 }",
        "if true { 1 % 0 }",
        "if true { 1 + true }",
        "for i in range(0, 2, 0) { i }",
        "assert(false)",
        "fn recurse() -> int: recurse()\nrecurse()",
        "fn deep(n: int) -> int { if n > 0 { deep(n - 1) } else: 2 }\ndeep(90)",
    ] {
        same_diagnostic(source);
    }
}

#[test]
fn mixed_numeric_comparison_large_integers_and_extreme_ranges() {
    check(
        r#"
let total = 0
for i in range(9223372036854775806, 9223372036854775807, 3) { total++ }
for i in range(-9223372036854775807, -9223372036854775808, -3) { total++ }
if 9007199254740993 > 9007199254740992.0 { total++ }
if 9007199254740992.0 < 9007199254740993 { total++ }
if 1 ** 9223372036854775807 == 1 { total++ }
if !((0.0/0.0) <= 1) { total++ }
total
"#,
        "6",
    );
}

#[test]
fn fallback_never_replays_and_never_mistakes_a_shadow_for_a_builtin() {
    let source = "let n = 0\nwhile n < 3 { n++ }\nlet x = &n\n*x";
    let mut vm = fresh(Engine::Bytecode);
    assert!(
        failure(&mut vm, source)
            .message
            .contains("requires the interpreter")
    );
    assert!(failure(&mut vm, "n").message.contains("unknown variable"));
    vm.set_engine(Engine::Auto);
    assert_eq!(run(&mut vm, source).unwrap().to_string(), "3");

    run(&mut vm, "fn range(n: int) -> [int]: [n, n]").unwrap();
    let source = "let sum = 0\nfor i in range(5) { sum += i }\nsum";
    vm.set_engine(Engine::Bytecode);
    assert!(
        failure(&mut vm, source)
            .message
            .contains("requires the interpreter")
    );
    vm.set_engine(Engine::Auto);
    assert_eq!(run(&mut vm, source).unwrap().to_string(), "10");
}

#[test]
fn checker_contracts_apply_to_pattern_and_block_slots() {
    use std::collections::HashMap;
    for text in [
        "fn f() { let n = 1; let d: any = true; n = d }\nf()",
        "let d: any = false\nfor i in range(3) { i = d }",
        "let d: any = false\nlet n = 1\nif true { n = d }",
    ] {
        let program = u_syntax::parse("vm.u", text).unwrap();
        let checked = u_types::analyze(&program, "vm.u", text, &[], &HashMap::new());
        assert!(checked.errors.is_empty(), "{text}\n{:?}", checked.errors);
        let mut expected = None;
        for engine in ENGINES {
            let mut vm = fresh(engine);
            vm.set_expression_types(HashMap::from([("vm.u".into(), checked.expr_types.clone())]));
            let error = vm.run(&program, "vm.u", text).unwrap_err();
            assert_eq!(
                error.message, "expected int, found bool",
                "{engine:?}: {text}"
            );
            let record = (error.span, error.trace.len());
            assert_eq!(expected.get_or_insert(record), &record);
        }
    }
}

#[test]
fn expression_results_survive_fused_assignments_and_branches() {
    check(
        r#"
let n: float = 1
let result = if true { n = 1 + 2 } else: 0
result / 2
"#,
        "1.5",
    );
    check(
        r#"
let n = 7
fn inc(x: int) -> int { n += x; n }
let a = n + inc(2)
let b = inc(1) + n
let c = inc(2) + inc(1)
a * 10000 + b * 100 + c
"#,
        "162025",
    );
    check(
        r#"
let n = 0
fn mark() -> int { n++; n }
let a = mark() + if true { mark() } else { mark() + 1 }
let b = true || (mark() > 0)
a + n
"#,
        "5",
    );
    same_diagnostic("fn f(n: int) -> int { if n > 0 { 1 + f(n - 1) } else: 0 }\nf(99)");
    same_diagnostic(
        "fn foo(x: int) -> int { let n: int = x; if n > 0: foo(n-1) else: n }\nfoo(99)",
    );
}

#[test]
fn scalar_register_pressure_and_rejected_signatures_are_safe() {
    let sum = std::iter::repeat_n("x", 33).collect::<Vec<_>>().join(" + ");
    check(&format!("fn long(x: int) -> int: {sum}\nlong(2)"), "66");
    let mut vm = fresh(Engine::Bytecode);
    for kind in [
        u_syntax::ParameterKind::PositionalOnly,
        u_syntax::ParameterKind::KeywordOnly,
        u_syntax::ParameterKind::VarPositional,
        u_syntax::ParameterKind::VarKeyword,
    ] {
        let source = if kind == u_syntax::ParameterKind::PositionalOnly {
            "let sentry = 3\nfn sample(n: int) -> int: n + 1\nsample(n:7)"
        } else {
            "let sentry = 3\nfn sample(n: int) -> int: n + 1\nsample(7)"
        };
        let mut program = u_syntax::parse("vm.u", source).unwrap();
        let u_syntax::Stmt::Def { params, .. } = &mut program.items[1] else {
            panic!("function")
        };
        params[0].kind = kind;
        let err = vm.run(&program, "vm.u", source).unwrap_err();
        assert!(err.message.contains("requires the interpreter"));
        assert!(
            failure(&mut vm, "sentry")
                .message
                .contains("unknown variable")
        );
    }
}

#[test]
fn guarded_stores_handle_promotion_and_checked_errors_before_commit() {
    check(
        r#"
fn accumulate(n: int) -> float {
    let partial: float = 0
    for i in range(n) {
        partial = i + 1
        partial += 0.5
    }
    partial / 2
}
accumulate(4)
"#,
        "2.25",
    );
    check(
        r#"
let amount: any = 0
if true { amount = 1.0 + 2.0 }
if true { amount = 1 + 2 }
amount / 2
"#,
        "1",
    );
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let source = "let n = 9223372036854775806\nfor i in range(3) { n += i }";
        let error = failure(&mut vm, source);
        assert!(error.message.contains("overflow"));
        assert_eq!(
            run(&mut vm, "n").unwrap().to_string(),
            "9223372036854775807"
        );
    }
    for source in [
        "fn bad(n: int) -> int { let a = 9223372036854775807; a += n; a }\nbad(1)",
        "fn bad(n: int) -> int { const a = 1; a += n; a }\nbad(1)",
        "fn bad(n: int) -> int { let a = 1; a /= n; a }\nbad(0)",
    ] {
        same_diagnostic(source);
    }
}

#[test]
fn checked_floor_shifts_and_eager_bits_run_in_both_bytecode_paths() {
    // Tuples select the general stack VM.
    check(
        "(-7 // 3, 7 // -3, -7 // -3, 7.5 // 2, -7 // 2.0, ~0, ~-1, -8 >> 2)",
        "(-3, -3, 2, 3, -4, -1, 0, -2)",
    );
    check(
        "(7 & 3, 8 | 1, 12 ^ 6, -1 << 63, 0 << 63, -1 >> 63)",
        "(3, 9, 10, -9223372036854775808, 0, -1)",
    );
    check(
        "let n=0\n(false & (n++ == 0), true | (n++ == 1), true ^ false, n)",
        "(false, true, true, 2)",
    );
    check(
        r#"
fn quotient(x:float, y:float)->float: x // y
let nan = quotient(0.0/0.0, 3.0)
nan != nan && quotient(1.0, 0.1) == 9.0 && 1.0/quotient(-0.0, 3.0) < 0
"#,
        "true",
    );
    // Loops and calls force scalar lowering, including fused stores.
    check(
        r#"
fn fold(x:int) -> int {
    for i in range(128) {
        x <<= 2
        x |= 3
        x &= 6
        x ^= 2
        x >>= 1
        x //= 2
    }
    ~x
}
fold(1)
"#,
        "-2",
    );
    check(
        r#"
let mask=1
fn shift()->int { mask=3; 2 }
mask <<= shift()
mask
"#,
        "4",
    );
    check(
        r#"
let n=0
let a=false
let b=true
a &= (n++ == 0)
b |= (n++ == 1)
b ^= a
if b: n else: 0
"#,
        "2",
    );
    check(
        "fn bucket(x:int, d:int)->int: (x // d) & 15\nbucket(-7, 3)",
        "13",
    );
}

#[test]
fn binary_failures_preserve_sites_and_prior_compound_writes() {
    for source in [
        "~true",
        "1.0 & 2",
        "1 | false",
        "1 << -1",
        "1 >> 64",
        "1 << 63",
        "-9223372036854775808 // -1",
        "1 // 0",
        "1.0 // 0",
        "1 // -0.0",
        "fn quotient(x:int,y:int)->int: x // y\nquotient(1,0)",
        "fn mask(x:int,k:int)->int: x << k\nmask(1,63)",
        "fn bad(x:float)->float: x // 0.0\nbad(2.0)",
    ] {
        same_diagnostic(source);
    }
    let source = "let x=1\nfor i in range(100) { x <<= 1 }";
    same_diagnostic(source);
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let error = failure(&mut vm, source);
        assert!(error.message.contains("overflow"));
        assert_eq!(
            run(&mut vm, "x").unwrap().to_string(),
            "4611686018427387904"
        );
    }
}

#[test]
fn comparison_chains_preserve_middle_values_and_evaluate_once_in_order() {
    // Tuples, arrays, preexisting names and strings exercise the value VM.
    check(
        "let x=1\n(0 < x++ < x, x, 2 > x++ < x++, x, x++ < x++ < x++, x)",
        "(true, 2, false, 3, true, 6)",
    );
    check(
        r#"("a" == "a" != "b", [1] == [1] != [2], 3 < 2 < missing, (2 < 3) == true)"#,
        "(true, true, false, true)",
    );
    check(
        "(0 == 1 == 1/0, 1 <= 2 == 2 != 3 > 2 >= 1, false != true == true)",
        "(false, true, true)",
    );

    // A function forces the scalar compiler. The first comparison's left
    // operand must be captured before its right operand changes the slot.
    check(
        r#"
let x=1
fn replace()->int { x=9; 2 }
if x < replace() < x { x } else { -1 }
"#,
        "9",
    );
    check(
        r#"
let log=0
fn emit(n:int)->int { log=10*log+n; n }
let a = emit(1) < emit(2) <= emit(2) < emit(4)
let b = emit(7) < emit(6) < emit(8)
if a && !b { log } else { 0 }
"#,
        "122476",
    );
    check(
        r#"
fn between(n:int)->bool: 0.5 < n < 2.5
let x=false
let hits=0
for i in range(7) {
    x = 0 < i <= 4 != 5
    if x && between(i) { hits += i }
}
hits
"#,
        "3",
    );
    check(
        r#"
fn compare(x:float)->bool: x != x < 0.0
compare(0.0/0.0) || 9007199254740992.0 < 9007199254740993 < 9007199254740994.0
"#,
        "true",
    );
}

#[test]
fn chain_exit_drops_exactly_the_partial_expression_and_preserves_outer_values() {
    check(
        r#"
fn add_if(sum:int, test:bool, i:int)->int { if test { sum+i } else { sum } }
let sum=0
for i in range(10) {
    sum = add_if(sum, 0 <= (if i == 2 { continue } else: i) < (if i == 6 { break } else: 9), i)
}
sum
"#,
        "13",
    );
    check(
        r#"
fn choose(n:int)->bool {
    0 < n < (if n == 1 { return true } else: 0)
}
let i=0
while -1 < i < 4 { i++ }
if choose(1) && !choose(0) && !choose(2) { i } else { -1 }
"#,
        "4",
    );
    check(
        r#"
fn both(a:bool,b:bool)->bool: a && b
both(0 < 1 < 2, 9 < 2 < 1/0) == false == (1 == 2 == 3)
"#,
        "true",
    );
}

#[test]
fn comparison_chain_errors_preserve_adjacent_pair_sites_and_prior_effects() {
    for source in [
        "1 < true < 3",
        "1 < 2 < false",
        "1 < 2 < 3 < 1/0",
        "fn bad(x:int)->bool: 0 < x <= true < 3\nbad(2)",
        "fn bad(x:int)->bool: 3 < x < x + 1\nbad(9223372036854775807)",
    ] {
        same_diagnostic(source);
    }
    for engine in ENGINES {
        let mut vm = fresh(engine);
        let source = "let i=1\n0 < i++ < false < i++";
        let error = failure(&mut vm, source);
        assert_eq!(error.span.offset(), source.find("i++").unwrap());
        assert_eq!(error.span.len(), "i++ < false".len());
        assert_eq!(run(&mut vm, "i").unwrap().to_string(), "2");
    }
}

#[test]
fn membership_in_a_chain_declines_before_any_effect_and_auto_runs_once() {
    let source = "let i=1\nlet ok=0 < i++ in [1,2]\n(ok,i)";
    let mut vm = fresh(Engine::Bytecode);
    assert!(
        failure(&mut vm, source)
            .message
            .contains("requires the interpreter")
    );
    assert!(failure(&mut vm, "i").message.contains("unknown variable"));
    for engine in [Engine::Auto, Engine::Interpreter] {
        assert_eq!(
            run(&mut fresh(engine), source).unwrap().to_string(),
            "(true, 2)"
        );
    }
}

#[test]
fn rich_comparison_chains_keep_false_results_and_isolate_middle_arrays() {
    use std::{any::Any, cell::Cell, rc::Rc};
    use u_runtime::foreign::ForeignValue;

    #[derive(Clone)]
    struct Probe {
        truth: Rc<Cell<Option<bool>>>,
        tests: Rc<Cell<usize>>,
        calls: Rc<Cell<usize>>,
    }
    impl ForeignValue for Probe {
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
            "comparison result".into()
        }
        fn binary(&self, _: u_syntax::BinaryOp, other: Value, _: bool) -> Result<Value, String> {
            self.calls.set(self.calls.get() + 1);
            if let Value::Array(array) = other {
                array.borrow_mut()[0] = Value::Int(42);
                return Ok(Value::Bool(true));
            }
            Ok(Value::Foreign(Rc::new(self.clone())))
        }
        fn truthy(&self) -> Result<bool, String> {
            self.tests.set(self.tests.get() + 1);
            self.truth
                .get()
                .ok_or_else(|| "ambiguous comparison".into())
        }
    }
    for engine in ENGINES {
        let mut vm = fresh(Engine::Interpreter);
        let probe = Rc::new(Probe {
            truth: Rc::new(Cell::new(Some(false))),
            tests: Rc::default(),
            calls: Rc::default(),
        });
        let module = probe.clone();
        vm.set_foreign_module_loader(move |_| Ok(Value::Foreign(module.clone())));
        run(&mut vm, "use probe").unwrap();
        vm.set_engine(engine);
        let value = run(&mut vm, "probe < 0 < missing").unwrap();
        assert_eq!(value.to_string(), "comparison result");
        assert_eq!((probe.calls.get(), probe.tests.get()), (1, 1));

        probe.truth.set(Some(true));
        let value = run(&mut vm, "0 < probe < 7").unwrap();
        assert_eq!(value.to_string(), "comparison result");
        assert_eq!((probe.calls.get(), probe.tests.get()), (3, 2));

        let value = run(&mut vm, "probe == [2] == [2]").unwrap();
        assert!(matches!(value, Value::Bool(true)));

        probe.truth.set(None);
        let error = failure(&mut vm, "1 < 2 < probe < missing");
        assert!(error.message.contains("ambiguous comparison"));
        assert_eq!(error.span.offset(), 4);
        assert_eq!(error.span.len(), "2 < probe".len());
    }
}

#[test]
fn inlined_calls_preserve_nested_conversions_and_diagnostic_traces() {
    check(
        "fn widen(x:int)->float:x; fn half(x:float)->float:x/2; fn f(n:int)->float:half(widen(n))/2; f(7)",
        "1.75",
    );
    check(
        "fn diff(a:int,b:int)->int:a-b; fn pair(a:int,b:int)->int:diff(b,a)-diff(a,b); pair(4,12)",
        "16",
    );
    for call in [
        "fn f(n:int)->int:12 / n; fn g(x:int)->int:f(x-1)+2; fn h(x:int)->int:g(x+1); h(0)",
        "fn drop(x:int)->int:27; fn wrapper(x:any)->int:drop(x); wrapper(false)",
        "fn bad(x:int)->bool:x; fn wrapper(x:int)->bool:bad(x); wrapper(1)",
        "fn unit(x:int) {x+1}; fn consume(x:int) {unit(x)}; consume(9223372036854775807)",
    ] {
        same_diagnostic(call);
    }
}

#[test]
fn scalar_range_assignments_preserve_order_and_type_changes_across_polls() {
    check(
        r#"
fn score(x: float, y: float) -> float: x * 0.5 + y
fn fold(n: int, weight: int) -> float {
    let total: float = 0.0
    for i in range(n, 0, -2) { total += score(y: weight, x: i) }
    total
}
fold(10000, 3)
"#,
        "12517500",
    );
    check(
        r#"
let total: any = 1
for i in range(5001) { total = total + 0.5 }
for i in range(0) { total = 1 / 0 }
total
"#,
        "2501.5",
    );
    check(
        r#"
let weight = 3
let total = 0
for i in range(10) { total = total * 2 + i * weight }
total
"#,
        "3039",
    );
}

#[test]
fn failed_range_assignment_publishes_only_successful_rows() {
    let source = r#"
fn divide(x: int, y: int) -> int: x / y
let partial = 0
for i in range(10000) { partial += divide(5000 - i, 5000 - i) }
"#;
    same_diagnostic(source);
    for engine in ENGINES {
        let mut vm = fresh(engine);
        failure(&mut vm, source);
        assert_eq!(run(&mut vm, "partial").unwrap().to_string(), "5000");
    }
    same_diagnostic("const answer = 7\nfor i in range(3) { answer = i }");
    same_diagnostic("let t: int = 0\nfor i in range(100) { t = i * 0.25 }");
}

#[test]
fn range_assignments_respect_effectful_calls_and_recursive_depth_errors() {
    check(
        r#"
let visits = 0
fn step(i: int) -> int { visits += 1; i + visits }
let total = 0
for i in range(5) { total += step(i) }
total * 10 + visits
"#,
        "255",
    );
    same_diagnostic(
        r#"
fn fold(n: int) -> int {
    if n > 0 { return fold(n - 1) }
    let total: int = 0
    for i in range(100) { total += 2 * i + 1 }
    total
}
fold(400)
"#,
    );
}

#[test]
fn exported_range_helpers_keep_float_order_and_publish_before_failure() {
    // Calling an exported function through the embedding API exercises row
    // projection even when the whole program would also fit scalar bytecode.
    let text = r#"
fn term(x:int)->float: x * 0.75 - 1.0
fn accumulate(n:int)->float {
    let total:float = 0.0
    for i in range(n, 0, -3) { total += term(i) }
    total
}
accumulate
"#;
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = fresh(engine);
        let function = run(&mut vm, text).unwrap();
        for n in [0i64, 1, 6145, 10001] {
            let expected = (1..=n)
                .rev()
                .step_by(3)
                .fold(0.0, |acc, x| acc + (x as f64 * 0.75 - 1.0));
            let actual = vm
                .call_value(function.clone(), CallArgs::positional([Value::Int(n)]))
                .unwrap();
            assert!(matches!(actual, Value::Float(x) if x.to_bits() == expected.to_bits()));
        }
        let fail = run(
            &mut vm,
            r#"
let partial:int = 0
fn divide(i:int)->int: 10 / (i-3)
fn failing(n:int)->int {
    for i in range(n) { partial += divide(i) }
    partial
}
failing
"#,
        )
        .unwrap();
        let error = vm
            .call_value(fail, CallArgs::positional([Value::Int(7)]))
            .unwrap_err();
        assert!(error.contains("division by zero"), "{error}");
        assert!(matches!(run(&mut vm, "partial"), Ok(Value::Int(-18))));
    }
}
