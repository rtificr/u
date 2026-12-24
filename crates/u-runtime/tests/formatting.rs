use std::{any::Any, cell::RefCell, rc::Rc};
use u_runtime::{
    Engine, Interpreter, RuntimeError, Value,
    foreign::{CallArgs, ForeignValue},
};

fn run(vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
    let program = u_syntax::parse("fields.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    vm.run(&program, "fields.u", text)
}

#[test]
fn fields_evaluate_once_in_order_and_respect_native_display() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let text = r#"let n=7
let label="🧪模型"
let report=f"{{{n++:04d}}} {n++:04d} {n=} [{label:·^5.2s}] loss={0.125:.4f} p={0.925:.2%} {true} {()}"
(report,n)"#;
        assert_eq!(
            run(&mut vm, text).unwrap().to_string(),
            "({0007} 0008 n=9 [·🧪模··] loss=0.1250 p=92.50% true (), 9)"
        );
    }
}

#[test]
fn dynamic_native_failures_point_at_the_format_specification() {
    for spec in [".2s", "🦀>10q", "5000d", ".257f"] {
        let text = format!(r#"let x:any=1; f"🔥 {{x:{spec}}}""#);
        let error = run(&mut Interpreter::default(), &text).unwrap_err();
        assert!(error.message.contains("format"), "{error}");
        let span = error.span;
        assert_eq!(&text[span.offset()..span.offset() + span.len()], spec);
    }
}

#[derive(Default)]
struct Host(RefCell<Vec<String>>);
impl ForeignValue for Host {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        "fallback".into()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        Err("not callable".into())
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        Err("no member".into())
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        Err("no member".into())
    }
    fn format(&self, spec: &str) -> Result<String, String> {
        self.0.borrow_mut().push(spec.to_owned());
        match spec {
            "bad" => Err("invalid host format".into()),
            _ => Ok(format!("[{spec}]")),
        }
    }
}

#[test]
fn the_host_owns_even_empty_formats_and_can_fail_before_the_next_field() {
    let host = Rc::new(Host::default());
    let foreign = host.clone();
    let mut vm = Interpreter::default();
    vm.set_foreign_module_loader(move |_| Ok(Value::Foreign(foreign.clone())));
    assert_eq!(
        run(
            &mut vm,
            r#"use host; f"{host} {host:%Y-%m-%d} {host:Δ: custom}""#
        )
        .unwrap()
        .to_string(),
        "[] [%Y-%m-%d] [Δ: custom]"
    );
    let err = run(&mut vm, r#"f"{host:bad} {host:skipped}""#).unwrap_err();
    assert!(err.message.contains("invalid host format"));
    assert_eq!(*host.0.borrow(), ["", "%Y-%m-%d", "Δ: custom", "bad"]);
}
