//! This embedding process temporarily intercepts protocol wrapper creation.
//! A callback must see mutable U sources without a borrow during conversion.
use indexmap::IndexMap;
use pyo3::{exceptions::PyRuntimeError, prelude::*, types::PyCFunction};
use std::{cell::RefCell, rc::Rc};
use u_runtime::{Interpreter, Key, Value};

#[derive(Default)]
struct Sources {
    array: Rc<RefCell<Vec<Value>>>,
    dict: Rc<RefCell<IndexMap<Key, Value>>>,
}

thread_local! {
    static SOURCES: Sources = Sources::default();
}

#[test]
fn a_nested_python_call_can_mutate_both_enclosing_collections() {
    // Exporting a U instance with __len__ calls Python to select its
    // protocol type. This provides deterministic reentry while building
    // the tuple, before the enclosing dictionary and list are complete.
    let mut interpreter = Interpreter::default();
    let source = "class Row { fn __len__() -> int: 7 }\nRow()";
    let program = u_syntax::parse("row.u", source).unwrap();
    let row = interpreter.run(&program, "row.u", source).unwrap();
    let context = interpreter.callback_context();
    let array = SOURCES.with(|state| {
        let slice = Value::Slice {
            start: None,
            stop: Some(Box::new(Value::Int(3))),
            step: None,
        };
        state
            .dict
            .borrow_mut()
            .insert(Key::S("part".into()), Value::Tuple(vec![slice, row]));
        state
            .array
            .borrow_mut()
            .push(Value::Dict(state.dict.clone()));
        Value::Array(state.array.clone())
    });

    let module = u_python::import_configured("python").unwrap();
    Python::attach(|py| {
        let bridge = u_python::host::export(py, &module, &context).unwrap();
        let bridge = bridge.bind(py);
        let original = bridge.getattr("_protocol_type").unwrap();
        let construct = original.clone().unbind();
        let callback = PyCFunction::new_closure(py, None, None, move |args, _| {
            SOURCES.with(|state| {
                state
                    .array
                    .try_borrow_mut()
                    .map_err(|_| PyRuntimeError::new_err("array still borrowed"))?
                    .clear();
                state
                    .dict
                    .try_borrow_mut()
                    .map_err(|_| PyRuntimeError::new_err("dict still borrowed"))?
                    .clear();
                construct.call1(args.py(), args)
            })
        })
        .unwrap();
        bridge.setattr("_protocol_type", callback).unwrap();
        let result = u_python::host::export(py, &array, &context);
        bridge.setattr("_protocol_type", original).unwrap();

        // The caller still receives the original snapshots, including the
        // new wrapper, even though both source containers have been emptied.
        let result = result.unwrap().into_bound(py);
        assert_eq!(result.len().unwrap(), 1);
        let part = result.get_item(0).unwrap().get_item("part").unwrap();
        assert_eq!(part.len().unwrap(), 2);
        let slice = part.get_item(0).unwrap();
        assert_eq!(
            slice.repr().unwrap().to_str().unwrap(),
            "slice(None, 3, None)"
        );
        assert_eq!(part.get_item(1).unwrap().len().unwrap(), 7);
    });
    SOURCES.with(|state| {
        assert!(state.array.borrow().is_empty());
        assert!(state.dict.borrow().is_empty());
    });
}
