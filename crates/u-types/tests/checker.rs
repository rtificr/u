#[test]
fn validates_annotations_and_reassignment() {
    let source = "let age: int = 1\nage = \"old\"";
    let program = u_syntax::parse("test.u", source).unwrap();
    let error = u_types::check(&program, "test.u", source).unwrap_err();
    assert!(error.message.contains("expected"));
}

#[test]
fn infers_arrays_and_allows_any() {
    let source = "let values = [1, 2, 3]\nvalues";
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn optional_interfaces_enrich_foreign_module_types() {
    let interface = u_syntax::parse_interface(
        "numpy.ui",
        "module numpy\nclass ndarray {\n    let shape: [int]\n    fn mean() -> float\n}\nfn array<T>(values: [T]) -> ndarray\n",
    )
    .unwrap();
    let source = "use numpy as np\nlet values: ndarray = np.array([1, 2])\nlet average: float = values.mean()";
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check_with_interfaces(&program, "test.u", source, &[interface]).unwrap();
}

#[test]
fn checks_function_contracts_without_requiring_annotations_at_call_sites() {
    let source = r#"
fn add(left: int, right: int) -> int: left + right
let total: int = add(2, 3)
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn diagnoses_known_function_argument_and_return_mistakes() {
    let source = r#"
fn increment(value: int) -> int: "wrong"
increment("wrong")
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    let error = u_types::check(&program, "test.u", source).unwrap_err();
    assert!(!error.message.is_empty());
}

#[test]
fn checks_collection_methods_declared_in_the_core_library() {
    let source = "let values = [1, 2]\nvalues.push(3)\nlet count: int = values.len()\nlet lookup = {\"one\": 1}\nlet value: int = lookup.get(\"one\")";
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn collection_method_generics_are_instantiated_from_the_core_declaration() {
    let source = "let values = [1, 2]\nvalues.push(\"wrong\")";
    let program = u_syntax::parse("test.u", source).unwrap();
    let error = u_types::check(&program, "test.u", source).unwrap_err();
    assert!(error.message.contains("int") && error.message.contains("str"));
}

#[test]
fn an_empty_tuple_is_the_unit_type() {
    let source = "let value: () = ()\nfn reset() -> (): ()";
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn language_declarations_with_unit_returns_type_check() {
    let source = r#"
@lang("array")
class Array<T> {
    @lang("array.push")
    fn push(value: T) -> ()
}
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn signature_only_language_declarations_preserve_non_unit_results() {
    let source = r#"
@lang("array")
class Array<T> {
    @lang("array.len")
    fn len() -> int
}
"#;
    let program = u_syntax::parse("core.u", source).unwrap();
    u_types::check(&program, "core.u", source).unwrap();
}

#[test]
fn bracket_array_and_fn_types_are_first_class() {
    let source = r#"
fn consume(value: int) -> () {}
let values: [int] = [1, 2]
let callback: fn(int) = consume
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn typed_lambdas_inhabit_function_types() {
    let source = r#"
let double: fn(int) -> int = |value: int| value * 2
let answer: int = double(21)
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn core_result_is_a_declared_enum_with_exhaustive_matching() {
    let source = r#"
let result: Result<int, str> = Ok(42)
let value: int = match result {
    Ok(number): number
    Err(_): 0
}
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn enum_functions_have_member_function_types() {
    let source = r#"
enum Status {
    Ready
    fn isReady(value: Status) -> bool: true
}
let ready: bool = Status.isReady(Ready)
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn for_loops_infer_the_element_type_of_collections() {
    let source = r#"
let total: int = 0
for value in [1, 2, 3] {
    total = total + value
}
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn callable_classes_type_check_as_functions() {
    let source = r#"
class Doubler {}
impl fn(value: int) -> int for Doubler {
    value * 2
}
let doubler = Doubler()
let result: int = doubler(21)
let callback: fn(int) -> int = doubler
let also_a_result: int = callback(21)
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn explicit_returns_are_checked_without_mistaking_a_block_for_unit() {
    let source = "fn answer() -> int { return 42 }\nanswer()";
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn iterators_preserve_their_element_type() {
    let source = r#"
let values = [1, 2]
let iterator: Iterator<int> = values.iter()
let next: Option<int> = iterator.next()
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn result_combinators_are_typed_from_the_core_enum_source() {
    let source = r#"
let value: Result = Result.map(Ok(1), |number: any| number + 1)
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn enum_instance_methods_bind_declared_type_parameters_and_infer_new_ones() {
    let source = r#"
let value: Option<int> = Some(1)
let mapped: Option<str> = value.map(|number: int| "one")
let absent: bool = value.isNone()
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn enum_instance_methods_reject_callbacks_with_the_wrong_payload_type() {
    let source = r#"
let value: Option<int> = Some(1)
value.map(|number: str| number)
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    let error = u_types::check(&program, "test.u", source).unwrap_err();
    assert!(!error.message.is_empty());
}

#[test]
fn generic_parameters_must_be_declared_by_the_function_or_enclosing_enum() {
    let source = "fn identity(value: T) -> T: value";
    let program = u_syntax::parse("test.u", source).unwrap();
    let error = u_types::check(&program, "test.u", source).unwrap_err();
    assert!(error.message.contains("must be declared"));

    let source = "fn identity<T>(value: T) -> T: value";
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}

#[test]
fn user_operator_interfaces_supply_operator_types() {
    let source = r#"
class Distance {}
impl Sub for Distance {
    fn sub(other: Distance) -> Distance: self
}
let left = Distance()
let right = Distance()
let difference: Distance = left - right
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    u_types::check(&program, "test.u", source).unwrap();
}
