use u_runtime::Interpreter;

fn execute(source: &str) -> String {
    let program = u_syntax::parse("test.u", source).unwrap();
    Interpreter::default()
        .run(&program, "test.u", source)
        .unwrap()
        .to_string()
}

#[test]
fn arrays_are_value_semantic_but_references_share() {
    assert_eq!(
        execute(
            r#"
        let a = [1, 2]
        let b = a
        b.push(3)
        let shared = &a
        shared.push(4)
        (a, b)
    "#
        ),
        "([1, 2, 4], [1, 2, 3])"
    );
}

#[test]
fn indexing_and_references_are_writable_places() {
    assert_eq!(
        execute(
            r#"
        let values = [10, 20]
        let item = &values[1]
        *item = 99
        values[0]++
        (values[0], values[1])
    "#
        ),
        "(11, 99)"
    );
}

#[test]
fn dictionaries_support_indexing_and_core_methods() {
    assert_eq!(
        execute(
            r#"
        let ages = {"Alice": 20}
        ages.insert("Bob", 25)
        ages["Alice"] = 21
        let found = ages.containsKey("Bob")
        let count = ages.len()
        (ages["Alice"], found, count, ages.get("missing"))
    "#
        ),
        "(21, true, 2, ())"
    );
}

#[test]
fn tuples_and_array_methods_work() {
    assert_eq!(
        execute(
            r#"
        let values = [1, 3]
        values.insert(1, 2)
        let removed = values.remove(0)
        (removed, values.contains(2), values.len(), values)
    "#
        ),
        "(1, true, 2, [2, 3])"
    );
}
