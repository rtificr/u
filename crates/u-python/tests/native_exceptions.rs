//! A separate test executable verifies the no-interpreter path before any
//! other integration test or Python import can initialize CPython.
use pyo3::Python;
use u_runtime::Interpreter;

#[test]
fn native_try_and_finally_do_not_initialize_cpython() {
    assert!(Python::try_attach(|_| ()).is_none());
    let source = r#"
assert(int("a",16) == 10 && abs(-3)==3)
assert(float("0.25")==0.25 && str(false)=="false" && !bool([]))
let cleaned = false
let message = try { raise "native" } except as e { e } finally { cleaned = true }
(message, cleaned)
"#;
    let program = u_syntax::parse("native.u", source).unwrap();
    let mut vm = Interpreter::default();
    vm.set_exception_handler(u_python::PythonExceptions);
    let result = vm.run(&program, "native.u", source).unwrap();
    assert_eq!(result.to_string(), "(native, true)");
    assert!(Python::try_attach(|_| ()).is_none());
}
