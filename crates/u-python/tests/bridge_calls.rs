//! This test replaces private Python helpers in its own embedding process.
use pyo3::{prelude::*, types::PyDict};
use u_runtime::{Interpreter, Value, foreign::CallArgs};

#[test]
fn bridge_helpers_preserve_caller_frames_and_live_module_lookup() {
    let interpreter = Interpreter::default();
    let context = interpreter.callback_context();
    let module = u_python::import_configured("python").unwrap();
    Python::attach(|py| {
        let globals = PyDict::new(py);
        let bridge = u_python::host::export(py, &module, &context).unwrap();
        globals.set_item("bridge", bridge).unwrap();
        let run = |source| py.run(source, Some(&globals), None).unwrap();
        run(c"
import sys
import types

def probe(*args, **kwargs):
    caller = sys._getframe(1)
    assert caller.f_locals['function'] is probe
    return len(args) + len(kwargs)

bridge.probe = probe
original = bridge._call1
");
        let Value::Foreign(probe) = u_python::import_configured("python.probe").unwrap() else {
            panic!("missing Python probe")
        };
        let call = |args| probe.call_with_context(args, &context);
        for n in 0..=4 {
            let args = CallArgs::positional(vec![Value::Int(1); n]);
            assert!(matches!(call(args), Ok(Value::Int(x)) if x == n as i64));
        }
        let mut keyword = CallArgs::default();
        keyword.named.insert("x".into(), Value::Int(2));
        assert!(matches!(call(keyword), Ok(Value::Int(1))));

        let single = || call(CallArgs::positional([Value::Int(40)]));
        run(c"bridge._call1 = lambda operation, x: x + 1");
        assert!(matches!(single(), Ok(Value::Int(41))));
        run(c"
del bridge._call1
def fallback(name):
    if name == '_call1':
        return lambda operation, x: x + 2
    raise AttributeError(name)
bridge.__getattr__ = fallback
");
        assert!(matches!(single(), Ok(Value::Int(42))));
        run(c"
del bridge.__getattr__
bridge._call1 = original
class Intercept(types.ModuleType):
    def __getattribute__(self, name):
        if name == '_call1':
            raise LookupError('helper unavailable')
        return super().__getattribute__(name)
bridge.__class__ = Intercept
");
        let error = single().unwrap_err();
        assert!(error.contains("LookupError: helper unavailable"), "{error}");
        assert!(error.contains("in __getattribute__"), "{error}");
        run(c"bridge.__class__ = types.ModuleType");
        assert!(matches!(single(), Ok(Value::Int(1))));
    });
}
