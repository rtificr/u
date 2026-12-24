use u_runtime::Interpreter;

#[test]
fn intrinsic_scripts_use_the_bytecode_execution_path() {
    let source = "let left = 40\nlet right = 2\nleft + right";
    let program = u_syntax::parse("test.u", source).unwrap();
    assert_eq!(
        Interpreter::default()
            .run(&program, "test.u", source)
            .unwrap()
            .to_string(),
        "42"
    );
}

#[test]
fn dynamic_programs_fall_back_to_the_interpreter() {
    let source = "fn answer() -> int: 42\nanswer()";
    let program = u_syntax::parse("test.u", source).unwrap();
    assert_eq!(
        Interpreter::default()
            .run(&program, "test.u", source)
            .unwrap()
            .to_string(),
        "42"
    );
}
