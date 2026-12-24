use u_runtime::Interpreter;

fn execute(source: &str) -> String {
    let program = u_syntax::parse("test.u", source).unwrap();
    Interpreter::default()
        .run(&program, "test.u", source)
        .unwrap()
        .to_string()
}

#[test]
fn classes_construct_and_dispatch_overrides() {
    assert_eq!(
        execute(
            r#"
        class Animal {
            let name = ""
            fn init(name: str) -> () { self.name = name }
            fn speak() -> str: "animal"
        }
        class Dog: Animal {
            fn speak() -> str: "dog"
        }
        let dog = Dog("Fido")
        (dog.name, dog.speak())
    "#
        ),
        "(Fido, dog)"
    );
}

#[test]
fn instance_fields_are_writable_places() {
    assert_eq!(
        execute(
            r#"
        class Counter {
            let value = 0
            fn increment() -> () { self.value++ }
        }
        let counter = Counter()
        counter.increment()
        counter.value
    "#
        ),
        "1"
    );
}

#[test]
fn enums_and_match_bind_variant_values() {
    assert_eq!(
        execute(
            r#"
        enum Shape<T> { Circle(float) Point }
        let shape = Circle(4.0)
        match shape {
            Circle(radius): radius * 2.0
            Point: 0.0
        }
    "#,
        ),
        "8"
    );
}

#[test]
fn super_invokes_the_parent_implementation() {
    assert_eq!(
        execute(
            r#"
        class Animal { fn speak() -> str: "animal" }
        class Dog: Animal { fn speak() -> str: super.speak() + " dog" }
        Dog().speak()
    "#,
        ),
        "animal dog"
    );
}

#[test]
fn interface_implementations_supply_operator_behavior() {
    assert_eq!(
        execute(
            r#"
        interface Add<Rhs, Output> { fn add(other: Rhs) -> Output }
        interface Eq<Rhs> { fn eq(other: Rhs) -> bool }
        class Score { let value = 0 fn init(value: int) -> () { self.value = value } }
        impl Add for Score { fn add(other: Score) -> Score { Score(self.value + other.value) } }
        impl Eq for Score { fn eq(other: Score) -> bool { self.value == other.value } }
        let a = Score(2)
        let b = Score(3)
        (a + b).value == 5 && a == Score(2)
    "#,
        ),
        "true"
    );
}
