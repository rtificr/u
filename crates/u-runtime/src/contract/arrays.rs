//! Allocation, alias and depth invariants at array contract boundaries.
use super::*;

fn array(values: Vec<Value>) -> Array {
    Rc::new(RefCell::new(values))
}

fn row(ty: Type) -> Type {
    Type::Array(Box::new(ty))
}

fn into_array(value: Value) -> Array {
    let Value::Array(items) = value else {
        panic!("missing array")
    };
    items
}

#[test]
fn unbound_size_queries_observe_the_array_without_allocating_a_copy() {
    let vm = Interpreter::default();
    let source = Source::synthetic("size.u");
    let items = array(vec![Value::Int(2), Value::Int(3)]);
    for (method, shared) in [
        ("len", true),
        ("isEmpty", true),
        ("popOption", false),
        ("asReversed", false),
    ] {
        let callable = Value::UnboundMethod(MethodOwner::Native("Array"), method.into());
        let captured = Passing::for_call(&callable)
            .capture(&vm.session, Value::Array(items.clone()), &source, &(0..0))
            .unwrap_or_else(|_| panic!("cannot capture receiver for Array::{method}"));
        assert_eq!(
            Rc::ptr_eq(&items, &into_array(captured)),
            shared,
            "{method}"
        );
    }
}

#[test]
fn unobserved_exact_rows_keep_their_allocation_and_gain_a_contract() {
    let vm = Interpreter::default();
    let session = &vm.session;
    for (ty, item, wrong) in [
        (Type::Int, Value::Int(31), Value::Bool(false)),
        (Type::Bool, Value::Bool(true), Value::Int(1)),
        (Type::Str, Value::Str("☺".into()), Value::Unit),
        (Type::Unit, Value::Unit, Value::Int(0)),
        (Type::Float, Value::Float(f64::NAN), Value::Bool(true)),
    ] {
        let a = array(vec![item.clone(), item]);
        let before = Rc::as_ptr(&a);
        let checked = into_array(session.coerce(&row(ty), Value::Array(a)).unwrap());
        assert_eq!(Rc::as_ptr(&checked), before);
        assert!(session.array_element(&checked, wrong).is_err());
    }
}

#[test]
fn tuple_fields_reuse_unique_arrays_without_merging_shared_or_weakly_held_rows() {
    let vm = Interpreter::default();
    let session = &vm.session;
    let original = array(vec![Value::Int(1)]);
    let fresh = array(vec![Value::Int(2)]);
    let weakly_held = array(vec![Value::Int(3)]);
    let fresh_addr = Rc::as_ptr(&fresh);
    let observer = Rc::downgrade(&weakly_held);
    let input = Value::Tuple(vec![
        Value::Array(original.clone()),
        Value::Array(original.clone()),
        Value::Array(fresh),
        Value::Array(weakly_held),
    ]);
    let expected = Type::Tuple(vec![row(Type::Int); 4]);
    let Value::Tuple(converted) = session.coerce(&expected, input).unwrap() else {
        panic!("missing tuple");
    };
    let rows: Vec<_> = converted.into_iter().map(into_array).collect();
    assert!(!Rc::ptr_eq(&rows[0], &rows[1]));
    rows[0].borrow_mut().clear();
    assert_eq!(original.borrow().len(), 1);
    assert_eq!(rows[1].borrow().len(), 1);
    assert!(session.array_element_hint(&original).is_none());
    assert_eq!(Rc::as_ptr(&rows[2]), fresh_addr);
    assert!(observer.upgrade().is_none());
    assert!(
        rows.iter()
            .all(|a| session.array_element(a, Value::Bool(true)).is_err())
    );
}

#[test]
fn exact_scalar_rows_charge_the_same_depth_as_element_conversion() {
    let vm = Interpreter::default();
    let session = &vm.session;
    for tuple in [false, true] {
        let input = |values: Vec<Value>| {
            let list = Value::Array(array(values));
            if tuple {
                Value::Tuple(vec![list])
            } else {
                list
            }
        };
        let ty = if tuple {
            Type::Tuple(vec![row(Type::Float)])
        } else {
            row(Type::Float)
        };
        let level = if tuple { 4 } else { 2 };
        for cost in level - 1..=level + 2 {
            let _guard = session.reserve_depth(NESTING_LIMIT - cost).unwrap();
            assert_eq!(session.coerce(&ty, input(vec![])).is_ok(), cost >= level);
            for element in [Value::Float(1.), Value::Int(1)] {
                let result = session.coerce(&ty, input(vec![element; 17]));
                assert_eq!(result.is_ok(), cost >= level + 2);
                if let Err(error) = result {
                    assert!(error.contains("nesting limit"), "{error}");
                }
            }
        }
    }
}

#[test]
fn late_mismatch_keeps_its_index_and_widening_converts_every_value() {
    let vm = Interpreter::default();
    let session = &vm.session;
    let mut items = vec![Value::Int(1); 200];
    items.push(Value::Bool(true));
    let source = array(items);
    let error = session
        .coerce_at(
            &row(Type::Int),
            &Names::default(),
            Value::Array(source.clone()),
            CheckSite::Argument("labels"),
        )
        .expect_err("bad final element");
    assert!(
        error.contains("labels") && error.contains("[200]") && error.contains("expected int"),
        "{error}"
    );
    assert!(session.array_element_hint(&source).is_none());
    source.borrow_mut().pop();
    let widened = into_array(
        session
            .coerce(&row(Type::Float), Value::Array(source.clone()))
            .unwrap(),
    );
    assert!(
        widened
            .borrow()
            .iter()
            .all(|v| matches!(v, Value::Float(1.)))
    );
    assert!(source.borrow().iter().all(|v| matches!(v, Value::Int(1))));
}
