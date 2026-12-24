use crate::{boundary, conversion::opaque};
use pyo3::{
    exceptions::{PyOverflowError, PyTypeError},
    prelude::*,
    types::PyDict,
};
use u_runtime::Value;

#[test]
fn python_indexes_follow_the_integer_protocol_exactly_once() {
    Python::attach(|py| {
        let globals = PyDict::new(py);
        py.run(
            c"
calls = []
class Index:
    def __index__(self):
        calls.append('index')
        return -1
    def __getattribute__(self, name):
        raise AssertionError('lookup should use the actual type')
class OnlyInt:
    def __int__(self):
        calls.append('int')
        return 4
class Wrong:
    def __index__(self): return 2.5
class Integer(int):
    def __int__(self): raise AssertionError('overridden __int__')
    def __index__(self): raise AssertionError('overridden __index__')
failure = LookupError('index failed')
class Broken:
    def __index__(self):
        raise failure
",
            Some(&globals),
            None,
        )
        .unwrap();
        let index = |source| {
            let obj = py.eval(source, Some(&globals), None).unwrap();
            let Value::Foreign(value) = opaque(obj) else {
                unreachable!()
            };
            boundary::callback(|| value.as_index())
        };
        assert_eq!(index(c"Index()").unwrap(), -1);
        assert_eq!(index(c"Integer(42)").unwrap(), 42);
        assert_eq!(index(c"True").unwrap(), 1);
        assert_eq!(index(c"-(1<<63)").unwrap(), i64::MIN);
        assert_eq!(index(c"(1<<63)-1").unwrap(), i64::MAX);
        for expression in [c"OnlyInt()", c"Wrong()", c"1.0", c"'4'"] {
            assert!(
                index(expression)
                    .unwrap_err()
                    .is_instance_of::<PyTypeError>(py)
            );
        }
        for expression in [c"1<<63", c"-(1<<63)-1"] {
            assert!(
                index(expression)
                    .unwrap_err()
                    .is_instance_of::<PyOverflowError>(py)
            );
        }
        let err = index(c"Broken()").unwrap_err();
        assert!(
            err.value(py)
                .is(globals.get_item("failure").unwrap().unwrap())
        );
        assert!(err.traceback(py).is_some());
        let calls = globals
            .get_item("calls")
            .unwrap()
            .unwrap()
            .extract::<Vec<String>>()
            .unwrap();
        assert_eq!(calls, ["index"]);
    });
}
