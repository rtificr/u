//! Exact dictionary contracts keep ordinary conversion depth and ownership.
use super::*;

fn typed_dict(session: &Session) -> Dict {
    let ty = Type::Dict(Box::new(Type::Str), Box::new(Type::Float));
    let Value::Dict(dict) = session.coerce(&ty, Value::Dict(Dict::default())).unwrap() else {
        panic!("expected a dictionary")
    };
    dict
}

#[test]
fn string_lookup_keys_keep_their_owned_storage() {
    let vm = Interpreter::default();
    let session = &vm.session;
    for dict in [Dict::default(), typed_dict(session)] {
        let text = String::from("document/🦊");
        let original = text.as_ptr();
        let Key::S(key) = session.dict_key(&dict, Value::Str(text)).unwrap() else {
            panic!("expected a string key")
        };
        assert_eq!(key, "document/🦊");
        assert_eq!(key.as_ptr(), original);
    }
}

#[test]
fn typed_keys_and_values_reserve_the_same_depth_as_widening() {
    let vm = Interpreter::default();
    let session = &vm.session;
    let typed = typed_dict(session);
    let raw = Dict::default();
    for budget in 0..=3 {
        let _guard = session.reserve_depth(NESTING_LIMIT - budget).unwrap();
        let text = || Value::Str("row".into());
        assert!(session.dict_key(&raw, text()).is_ok());
        assert!(session.dict_element(&raw, Value::Int(4)).is_ok());
        for result in [
            session.dict_key(&typed, text()).map(Key::into_value),
            session.dict_element(&typed, Value::Float(4.0)),
            session.dict_element(&typed, Value::Int(4)),
        ] {
            if budget < 2 {
                assert!(result.unwrap_err().contains("nesting limit"));
            } else {
                assert!(result.is_ok(), "{result:?}");
            }
        }
    }
    assert!(matches!(
        session.dict_element(&typed, Value::Int(4)),
        Ok(Value::Float(4.0))
    ));
}
