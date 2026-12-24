//! Regression probes for storage, execution mode and control flow.
use std::process::Command;
use u_runtime::{Engine, Interpreter, RuntimeError, Value};

fn run(vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
    let program = u_syntax::parse("engine.u", text).unwrap_or_else(|err| panic!("{text}\n{err}"));
    vm.run(&program, "engine.u", text)
}

fn engines() -> impl Iterator<Item = Interpreter> {
    [Engine::Interpreter, Engine::Bytecode, Engine::Auto]
        .map(|engine| {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            vm
        })
        .into_iter()
}

#[test]
fn checked_integer_arithmetic_is_transactional_in_each_engine() {
    for mut vm in engines() {
        for text in [
            "1 / 0",
            "1 % 0",
            "-9223372036854775808 / -1",
            "-9223372036854775808 % -1",
            "9223372036854775807 + 1",
            "-9223372036854775808 - 1",
            "9223372036854775807 * 2",
            "-(-9223372036854775808)",
            "2 ** 63",
            "2 ** -1",
        ] {
            let error = run(&mut vm, text).unwrap_err();
            assert!(
                error.message.contains("integer"),
                "{text}: {}",
                error.message
            );
            assert_eq!(error.src.name(), "engine.u");
            assert_eq!(error.span.offset(), 0);
            let program = u_syntax::parse("engine.u", text).unwrap();
            let u_syntax::Stmt::Expr(expr) = &program.items[0] else {
                panic!("expression")
            };
            assert_eq!(error.span.len(), expr.span.len());
        }
        run(
            &mut vm,
            "let max = 9223372036854775807\nlet min = -9223372036854775808",
        )
        .unwrap();
        for text in ["max++", "min--", "max = max + 1", "min = min - 1"] {
            assert!(run(&mut vm, text).unwrap_err().message.contains("overflow"));
        }
        assert_eq!(
            run(&mut vm, "(max, min, (max-1)+1, (min+1)-1)")
                .unwrap()
                .to_string(),
            "(9223372036854775807, -9223372036854775808, 9223372036854775807, -9223372036854775808)"
        );
        assert_eq!(
            run(
                &mut vm,
                "(2 ** 3 ** 2, -2 ** 2, (-2) ** 63, 1 ** 9223372036854775807, 9.0 ** 0.5)"
            )
            .unwrap()
            .to_string(),
            "(512, -4, -9223372036854775808, 1, 3)"
        );
    }
}

#[test]
fn lazy_boolean_branches_skip_failing_and_effectful_rhs() {
    for mut vm in engines() {
        let result = run(
            &mut vm,
            r#"
let n = 0
let a = false && (1 / 0 == 0)
let b = true || (missing == true)
let c = false && (n++ == 0)
let d = true || (n++ == 0)
let e = false || (true && (n++ == 0))
(a,b,c,d,e,n)
"#,
        )
        .unwrap();
        assert_eq!(result.to_string(), "(false, true, false, true, true, 1)");
    }
}

#[test]
fn stores_persist_but_returned_arrays_do_not_alias_bindings() {
    for mut vm in engines() {
        assert_eq!(run(&mut vm, "42\nlet a = [[1]]").unwrap().to_string(), "()");
        let Value::Array(returned) = run(&mut vm, "a").unwrap() else {
            panic!("array")
        };
        let Value::Array(inner) = returned.borrow()[0].clone() else {
            panic!("inner array")
        };
        inner.borrow_mut().push(Value::Int(2));
        assert_eq!(run(&mut vm, "a").unwrap().to_string(), "[[1]]");
        assert_eq!(
            run(&mut vm, "let b: float = 3\nb / 2").unwrap().to_string(),
            "1.5"
        );
        assert_eq!(
            run(&mut vm, "let c = 1\n(c++,c,c = 9,c)")
                .unwrap()
                .to_string(),
            "(1, 2, 9, 9)"
        );
        let err = run(&mut vm, "let a = 99").unwrap_err();
        assert!(err.message.contains("duplicate"));
        assert_eq!(run(&mut vm, "a").unwrap().to_string(), "[[1]]");
    }
}

#[test]
fn unsupported_lowering_declines_before_any_statement_is_committed() {
    let mut vm = Interpreter::default();
    vm.set_engine(Engine::Bytecode);
    for source in [
        "let n = 2\n&n",
        "let n = 2\n*n",
        "let n = 2\n@replace let answer = 1",
        "let n = 2\nprint([n][0])",
    ] {
        assert!(
            run(&mut vm, source)
                .unwrap_err()
                .message
                .contains("requires the interpreter")
        );
        assert!(
            run(&mut vm, "n")
                .unwrap_err()
                .message
                .contains("unknown variable")
        );
    }
    vm.set_engine(Engine::Auto);
    assert_eq!(
        run(&mut vm, "let n = 2\nlet r = &n\n*r = 5\nn")
            .unwrap()
            .to_string(),
        "5"
    );
}

#[test]
fn mixed_numeric_operations_are_symmetric_and_promotions_change_values() {
    for mut vm in engines() {
        let result=run(&mut vm,r#"
let n: float = 3
let before = n / 2
n = 5
(before, n / 2, 1 + 1.5, 1.5 + 1, 1 == 1.0, 1.0 == 1, 9007199254740993 > 9007199254740992.0, 9223372036854775807 == 9223372036854775808.0)
"#).unwrap();
        assert_eq!(
            result.to_string(),
            "(1.5, 2.5, 2.5, 2.5, true, true, true, false)"
        );
    }
}

#[test]
fn returns_escape_all_expression_positions_to_the_innermost_call() {
    let text = r#"
fn one() -> int { let n = if true { return 1 } else: 2; 9 }
fn two() -> int { 9 + if true { return 2 } else: 3 }
fn three() -> int { let g = || { return 3 }; g() }
fn four() -> int { let n = [if true { return 4 } else: 5]; 9 }
fn five() -> int { for n in range(1,10) { if n == 5 { return n } }; 9 }
fn six() -> int { match Some(6) { Some(n) { return n } None { return 9 } } }
fn discard(): 42
let i = 0
(one(),two(),three(),four(),five(),six(),discard(),while i < 2 { i++ },for k in [1] { k })
"#;
    assert_eq!(
        run(&mut Interpreter::default(), text).unwrap().to_string(),
        "(1, 2, 3, 4, 5, 6, (), (), ())"
    );
    let err = run(&mut Interpreter::default(), "return 4").unwrap_err();
    assert!(err.message.contains("outside a function"));
}

#[test]
fn recursion_is_diagnosed_on_a_standard_test_thread() {
    const CHILD: &str = "ULANG_RUNTIME_RECURSION_CHILD";
    if std::env::var_os(CHILD).is_some() {
        for source in [
            "fn recurse() -> int: recurse()\nrecurse()",
            "class Loop { fn run() -> int { self.run() } }\nLoop().run()",
            "class Loop { let x = Loop() }\nLoop()",
            "fn nested() -> int: if true { nested() } else: 1\nnested()",
            "let a:any=()\nfor i in range(0,1000) { a=[a] }",
            "let a:any=()\nfor i in range(0,1000) { a=Some(a) }",
            "let a:any=()\nfor i in range(0,1000) { a=(i,a) }",
        ] {
            let error = run(&mut Interpreter::default(), source).unwrap_err();
            assert!(error.message.contains("nesting limit"), "{error}");
        }
        let linked = r#"
class Node { let next:any=() }
let head:any=()
for i in range(0,5000) {
    let current = Node()
    current.next = head
    head = current
}
head=()
"#;
        run(&mut Interpreter::default(), linked).unwrap();
    } else {
        let result = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("recursion_is_diagnosed_on_a_standard_test_thread")
            .arg("--nocapture")
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "child failed: {}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn interactive_submissions_report_the_completed_prefix_and_original_offsets() {
    let mut vm = Interpreter::default();
    let text = "let x = 1; x += 2; let value = 1 / 0; x = 99";
    let program = u_syntax::parse("<repl>.u", text).unwrap();
    vm.set_engine(Engine::Bytecode);
    let (completed, error) = vm
        .run_submission(&program.items, "<repl>.u", text)
        .unwrap_err();
    assert_eq!(completed, 0);
    assert!(error.message.contains("interpreter"));

    vm.set_engine(Engine::Interpreter);
    let (completed, error) = vm
        .run_submission(&program.items, "<repl>.u", text)
        .unwrap_err();
    assert_eq!(completed, 2);
    assert!(error.message.contains("division by zero"));
    assert_eq!(error.span.offset(), text.find("1 / 0").unwrap());
    assert_eq!(error.src.inner(), text);

    // The successful prefix survives. Pass only new statements with the
    // source that was checked, keeping their absolute byte offsets intact.
    let more = format!("{text}\nlet value = x * 14; value");
    let next = u_syntax::parse("<repl>.u", &more).unwrap();
    let value = vm
        .run_submission(&next.items[program.items.len()..], "<repl>.u", more)
        .unwrap();
    assert!(matches!(value, Value::Int(42)));
}
