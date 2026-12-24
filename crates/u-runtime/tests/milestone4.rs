use u_runtime::Interpreter;

fn execute(source: &str) -> String {
    let program = u_syntax::parse("test.u", source).unwrap();
    Interpreter::default()
        .run(&program, "test.u", source)
        .unwrap()
        .to_string()
}

#[test]
fn option_and_result_are_real_bootstrapped_enums() {
    assert_eq!(execute("Some(3)"), "Some(3)");
    assert_eq!(execute("None"), "None");
    assert_eq!(execute("Ok(\"ready\")"), "Ok(ready)");
    assert_eq!(execute("Err(\"nope\")"), "Err(nope)");
    assert_eq!(execute("resultOr(Err(\"nope\"), 42)"), "42");
}

#[test]
fn prelude_has_length_and_assertion_helpers() {
    assert_eq!(execute("len([1, 2, 3])"), "3");
    assert_eq!(execute("assert(true)"), "()");
}

#[test]
fn fixed_arity_prelude_contracts_reject_extra_arguments() {
    let source = "len(\"one\", \"two\")";
    let program = u_syntax::parse("test.u", source).unwrap();
    let error = Interpreter::default()
        .run(&program, "test.u", source)
        .unwrap_err();
    assert!(error.message.contains("len expects 1 argument"));
}

#[test]
fn python_style_decorators_wrap_declarations_from_bottom_to_top() {
    let source = r#"
fn outer(value: any) -> any: 1
fn inner(value: any) -> any: 2
@outer
@inner
let answer = 0
answer
"#;
    assert_eq!(execute(source), "1");
}

#[test]
fn decorator_factories_receive_their_arguments_before_the_declaration() {
    let source = r#"
fn replace(value: any) -> any: 7
fn configured(setting: any) -> any: replace
@configured("answer")
let answer = 0
answer
"#;
    assert_eq!(execute(source), "7");
}

#[test]
fn instances_with_callable_implementations_are_invoked_like_functions() {
    let source = r#"
class Doubler {}
impl fn(value: int) -> int for Doubler {
    value * 2
}
let doubler = Doubler()
doubler(21)
"#;
    assert_eq!(execute(source), "42");
}

#[test]
fn typed_lambdas_capture_their_lexical_environment() {
    let source = r#"
let scale = 2
let double: fn(int) -> int = |value: int| value * scale
double(21)
"#;
    assert_eq!(execute(source), "42");
}

#[test]
fn zero_argument_lambdas_use_rust_style_empty_pipes() {
    assert_eq!(execute("let answer = || 42\nanswer()"), "42");
}

#[test]
fn field_variants_require_named_arguments() {
    let source = r#"
enum Failure { Error { code: int, message: str } }
Error(message: "missing", code: 404)
"#;
    assert_eq!(execute(source), "Error(404, missing)");
}

#[test]
fn enums_expose_associated_functions() {
    let source = r#"
enum Status {
    Ready
    fn isReady(value: Status) -> bool: true
}
Status.isReady(Ready)
"#;
    assert_eq!(execute(source), "true");
}

#[test]
fn enum_discriminators_are_typed_and_available_on_values() {
    let source = r#"
enum Vehicle: str {
    "car": Car(float)
    "truck": Truck(int)
}
let vehicle = Car(1.5)
vehicle.discriminator
"#;
    assert_eq!(execute(source), "car");
}

#[test]
fn for_loops_and_native_iterators_follow_the_core_protocol() {
    let source = r#"
let total = 0
for value in [1, 2, 3] {
    total = total + value
}
let values = [4, 5]
let iterator = values.iter()
match iterator.next() {
    Some(first): total + first
    None: total
}
"#;
    assert_eq!(execute(source), "10");
}

#[test]
fn range_produces_a_core_iterator() {
    let source = r#"
let total = 0
for value in range(1, 5) {
    total = total + value
}
total
"#;
    assert_eq!(execute(source), "10");
}

#[test]
fn option_and_result_have_source_defined_combinators() {
    let source = r#"
let doubled = Result.map(Ok(21), |value: any| value * 2)
let fallback = Option.orElse(None, || Some(42))
match doubled {
    Ok(value): match fallback { Some(other): value + other None: value }
    Err(_): 0
}
"#;
    assert_eq!(execute(source), "84");
}

#[test]
fn enum_values_bind_their_declared_methods_as_instance_methods() {
    let source = r#"
let present = Some(1)
let absent = None
if absent.isNone(): 42 else: 0
"#;
    assert_eq!(execute(source), "42");
}

#[test]
fn primitive_operators_require_their_source_declared_language_contracts() {
    assert_eq!(execute("-1 + 3 * 7"), "20");
    assert_eq!(execute("!(false || false)"), "true");
}

#[test]
fn user_types_dispatch_every_arithmetic_operator_through_interface_methods() {
    let source = r#"
class Distance {}
impl Sub for Distance {
    fn sub(other: Distance) -> Distance: self
}
let left = Distance()
let right = Distance()
left - right
"#;
    assert_eq!(execute(source), "<Distance>");
}
