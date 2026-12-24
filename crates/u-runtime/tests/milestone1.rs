use u_runtime::Interpreter;

fn execute(source: &str) -> String {
    let program = u_syntax::parse("test.u", source).expect("program should parse");
    Interpreter::default()
        .run(&program, "test.u", source)
        .expect("program should run")
        .to_string()
}

#[test]
fn acceptance_program_runs() {
    assert_eq!(
        execute(
            r#"
        fn fib(n: int) -> int {
            if n <= 1: n
            else: fib(n - 1) + fib(n - 2)
        }
        let x = 10
        x++
        fib(x)
    "#
        ),
        "89"
    );
}

#[test]
fn blocks_loops_and_assignment_are_expressions() {
    assert_eq!(
        execute(
            r#"
        let total = 0
        let n = 1
        while n <= 5 {
            total = total + n
            n++
        }
        total
    "#
        ),
        "15"
    );
}

#[test]
fn closures_capture_their_lexical_scope() {
    assert_eq!(
        execute(
            r#"
        fn makeAdder(base: int) -> any {
            fn add(value: int) -> int: base + value
            add
        }
        let plusTwo = makeAdder(2)
        plusTwo(40)
    "#
        ),
        "42"
    );
}

#[test]
fn return_exits_a_brace_body() {
    assert_eq!(
        execute(
            r#"
        fn classify(n: int) -> str {
            if n > 0 {
                return "positive"
            }
            "not positive"
        }
        classify(4)
    "#
        ),
        "positive"
    );
}

#[test]
fn constants_cannot_be_reassigned() {
    let source = "const answer = 42\nanswer = 0";
    let program = u_syntax::parse("test.u", source).unwrap();
    let error = Interpreter::default()
        .run(&program, "test.u", source)
        .unwrap_err();
    assert!(error.message.contains("cannot reassign constant"));
}
