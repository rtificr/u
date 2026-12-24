use super::*;
use crate::{boundary, conversion::opaque};
use pyo3::exceptions::PyLookupError;

fn annotation(root: &Bound<'_, PyAny>, path: &[&str]) -> Rc<dyn ForeignType> {
    let Value::Foreign(root) = opaque(root.clone()) else {
        unreachable!()
    };
    root.nominal_type(path).unwrap()
}

#[test]
fn aliases_and_real_subclasses_ignore_metaclass_descriptors_and_spoofed_classes() {
    Python::attach(|py| {
        let module = PyModule::new(py, "guarded").unwrap();
        let dict = module.dict();
        dict.set_item("module", &module).unwrap();
        py.run(
            c"
events = []
def forbidden(*args):
    events.append('hook ran')
    raise AssertionError('unexpected Python protocol call')

class Hostile(type):
    __getattribute__ = __getattr__ = forbidden
    __instancecheck__ = __subclasscheck__ = __eq__ = forbidden
class Descriptor:
    __get__ = forbidden
class Base(metaclass=Hostile):
    class Nested: pass
    hidden = Descriptor()
class Child(Base): pass
class Imposter:
    __getattribute__ = forbidden
    __class__ = property(lambda self: Base)

Alias = Base
member = Child()
nested = type.__getattribute__(Base, 'Nested')()
imposter = Imposter()
unrelated = type('Base', (), {})
class BadName:
    __str__ = __repr__ = __eq__ = forbidden
class Broken:
    __module__ = BadName()
broken = Broken()
class Conflict:
    def __hash__(self): return hash('missing')
    __eq__ = forbidden
globals()[Conflict()] = True
class GuardedModule(type(module)):
    __getattribute__ = __getattr__ = forbidden
module.__class__ = GuardedModule
__getattr__ = forbidden
del module
events.clear()
",
            Some(&dict),
            None,
        )
        .unwrap();
        let item = |name: &str| dict.get_item(name).unwrap().unwrap();
        let base = annotation(module.as_any(), &["Base"]);
        let alias = annotation(module.as_any(), &["Alias"]);
        let other = annotation(module.as_any(), &["unrelated"]);
        let direct = annotation(&item("Base"), &[]);
        assert!(base.same(alias.as_ref()));
        assert!(alias.same(direct.as_ref()));
        assert!(!base.same(other.as_ref()));
        assert!(base.accepts(&opaque(item("member"))).unwrap());
        assert!(!base.accepts(&opaque(item("imposter"))).unwrap());
        let nested = annotation(module.as_any(), &["Child", "Nested"]);
        assert!(nested.accepts(&opaque(item("nested"))).unwrap());
        let hidden = annotation(module.as_any(), &["Child", "hidden"]);
        assert!(hidden.accepts(&Value::Unit).unwrap_err().contains("class"));
        let missing = annotation(module.as_any(), &["missing"]);
        assert!(
            missing
                .accepts(&Value::Unit)
                .unwrap_err()
                .contains("missing")
        );
        let diagnostic = |name| {
            let Value::Foreign(value) = opaque(item(name)) else {
                unreachable!()
            };
            value.type_name().unwrap()
        };
        assert_eq!(diagnostic("member"), "guarded.Child");
        assert_eq!(diagnostic("imposter"), "guarded.Imposter");
        assert_eq!(diagnostic("broken"), "Broken");
        assert!(item("events").is_empty().unwrap());
    });
}

#[test]
fn pending_targets_bind_once_and_weak_tokens_never_pin_the_original_class() {
    Python::attach(|py| {
        let module = PyModule::new(py, "pending").unwrap();
        let pending = annotation(module.as_any(), &["Later"]);
        assert!(
            pending
                .accepts(&Value::Int(7))
                .unwrap_err()
                .contains("unavailable")
        );
        py.run(c"class Later: pass", Some(&module.dict()), None)
            .unwrap();
        let obj = opaque(module.getattr("Later").unwrap().call0().unwrap());
        assert!(pending.accepts(&obj).unwrap());
        let first = annotation(module.as_any(), &["Later"]);
        assert!(pending.same(first.as_ref()));
        py.run(c"class Later: pass", Some(&module.dict()), None)
            .unwrap();
        let new = opaque(module.getattr("Later").unwrap().call0().unwrap());
        assert!(!pending.accepts(&new).unwrap());
        assert!(pending.accepts(&obj).unwrap());
        assert!(!first.same(annotation(module.as_any(), &["Later"]).as_ref()));
        drop(obj);
        py.import("gc").unwrap().call_method0("collect").unwrap();
        for token in [first, pending] {
            assert!(token.accepts(&new).unwrap_err().contains("expired"));
        }

        let temporary = PyModule::new(py, "short_lived").unwrap();
        let unresolved = annotation(temporary.as_any(), &["Deferred"]);
        drop(temporary);
        assert!(
            unresolved
                .accepts(&new)
                .unwrap_err()
                .contains("namespace has expired")
        );
    });
}

#[test]
fn speculative_failures_preserve_original_exceptions() {
    Python::attach(|py| {
        let module = PyModule::new(py, "errors").unwrap();
        module.add("data", 17).unwrap();
        let invalid = annotation(module.as_any(), &["data", "Bad"]);
        let original = PyLookupError::new_err("original");
        let result = boundary::callback::<()>(|| {
            boundary::remember(original.clone_ref(py), "original");
            assert!(invalid.accepts(&Value::Int(1)).unwrap_err().contains("Bad"));
            Err("original".into())
        });
        assert!(result.unwrap_err().value(py).is(original.value(py)));
    });
}

#[test]
fn native_representations_use_the_python_builtin_hierarchy_without_coercions() {
    Python::attach(|py| {
        let builtins = py.import("builtins").unwrap();
        let types = py.import("types").unwrap();
        for (name, value) in [
            ("bool", Value::Bool(false)),
            ("int", Value::Int(4)),
            ("float", Value::Float(2.5)),
            ("str", Value::Str("hello".into())),
            ("list", Value::Array(Default::default())),
            ("tuple", Value::Tuple(vec![Value::Int(1)])),
            ("dict", Value::Dict(Default::default())),
            (
                "slice",
                Value::Slice {
                    start: None,
                    stop: None,
                    step: None,
                },
            ),
        ] {
            assert!(
                annotation(builtins.as_any(), &[name])
                    .accepts(&value)
                    .unwrap()
            );
        }
        assert!(
            annotation(types.as_any(), &["NoneType"])
                .accepts(&Value::Unit)
                .unwrap()
        );
        assert!(
            annotation(types.as_any(), &["EllipsisType"])
                .accepts(&Value::Ellipsis)
                .unwrap()
        );
        assert!(
            annotation(builtins.as_any(), &["int"])
                .accepts(&Value::Bool(true))
                .unwrap()
        );
        assert!(
            !annotation(builtins.as_any(), &["bool"])
                .accepts(&Value::Int(1))
                .unwrap()
        );
        assert!(
            !annotation(builtins.as_any(), &["float"])
                .accepts(&Value::Int(1))
                .unwrap()
        );
    });
}

#[test]
fn imported_roots_reuse_weak_tokens_without_changing_plain_handles() {
    assert_eq!(
        size_of::<crate::PythonHandle<()>>(),
        size_of::<PythonValue>()
    );
    Python::attach(|py| {
        let module = PyModule::new(py, "root").unwrap();
        let import = || {
            let Value::Foreign(root) =
                crate::conversion::imported(module.clone().into_any()).unwrap()
            else {
                unreachable!()
            };
            root
        };
        let root = import();
        let first = root.nominal_type(&["Later"]).unwrap();
        assert!(Rc::ptr_eq(&first, &root.nominal_type(&["Later"]).unwrap()));
        py.run(c"class Later: pass", Some(&module.dict()), None)
            .unwrap();
        let obj = opaque(module.getattr("Later").unwrap().call0().unwrap());
        assert!(first.accepts(&obj).unwrap());
        py.run(c"class Later: pass", Some(&module.dict()), None)
            .unwrap();
        let new = opaque(module.getattr("Later").unwrap().call0().unwrap());
        assert!(
            !root
                .nominal_type(&["Later"])
                .unwrap()
                .accepts(&new)
                .unwrap()
        );
        assert!(
            import()
                .nominal_type(&["Later"])
                .unwrap()
                .accepts(&new)
                .unwrap()
        );
        drop(obj);
        py.import("gc").unwrap().call_method0("collect").unwrap();
        assert!(
            root.nominal_type(&["Later"])
                .unwrap()
                .accepts(&new)
                .unwrap_err()
                .contains("expired")
        );
    });
}
