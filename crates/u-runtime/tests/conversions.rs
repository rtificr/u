use u_runtime::{Engine, Interpreter, Value};

fn run(text: &str) -> Result<Value, String> {
    let program = u_syntax::parse("convert.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    let execute = |engine| {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.run(&program, "convert.u", text).map_err(|e| e.message)
    };
    let result = execute(Engine::Auto);
    let slow = execute(Engine::Interpreter);
    let observe = |result: &Result<Value, String>| {
        result
            .as_ref()
            .map(|v| v.to_string())
            .map_err(String::clone)
    };
    assert_eq!(observe(&result), observe(&slow), "{text}");
    result
}

fn check(text: &str) {
    let raw = run(text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    let ast = u_syntax::parse("convert.u", text).unwrap();
    let info = u_types::analyze(&ast, "convert.u", text, &[], &Default::default());
    assert!(info.errors.is_empty(), "{text}\n{:?}", info.errors);
    let mut vm = Interpreter::default();
    vm.set_expression_types([("convert.u".into(), info.expr_types)].into());
    vm.set_argument_types([("convert.u".into(), info.argument_types)].into());
    vm.set_call_contracts([("convert.u".into(), info.call_contracts)].into());
    let value = vm.run(&ast, "convert.u", text).unwrap();
    assert_eq!(raw.to_string(), value.to_string(), "{text}");
}

#[test]
fn defaults_truth_and_display_do_not_consume_iterators_or_rewrite_values() {
    check(
        r#"
assert(int()==0 && float()==0.0 && !bool() && str()=="")
assert(int(true)==1 && float(false)==0.0)
assert(!bool("") && !bool(()) && !bool([]) && !bool({}) && !bool(0.0))
assert(bool(" ") && bool([false]) && bool((0,)) && bool({"":0}))
assert(bool(-1) && !bool(-0.0) && bool(float("nan")))
let items=range(2)
assert(bool(items) && str(items)=="<iterator>")
assert(collect(items)==[0,1] && bool(items))
assert(str(())=="()" && str(true)=="true" && str(-0.0)=="-0")
assert(str(["hi", "世界"])=="[hi, 世界]")
assert(int(-1.99)==-1 && abs(-0.75)==0.75)
assert(str(abs(-0.0))=="0")
assert(int(float("-9223372036854775808")) == -9223372036854775808)
"#,
    );
}

#[test]
fn numeric_text_handles_prefixes_signed_minimum_and_separators() {
    check(
        r#"
let read = int
assert(read("   -0X_8000_0000_0000_0000  ", base:0) == -9223372036854775808)
assert(read("7fff_ffff_ffff_ffff",16) == 9223372036854775807)
assert(read("0b10",16) == 2832)
assert(read("\t+0b1_01\n",2) == 5)
assert(read("0O17",0) == 15)
assert(read("0_0",0)==0 && read("012")==12)
assert(read(...["1z"],...:{"base":36}) == 71)
assert(read("　+0_2_4  ")==24)
assert(float("-1_2.5e+0_1") == -125.0 && float(".25") == 0.25)
assert(float("+inf") > 1.0 && float("-Infinity") < -1.0)
assert(str(float("-1e-999")) == "-0")
assert(sorted([-10,1,-2], key:abs)==[1,-2,-10])
assert(sorted(["100","22","1"],key:int)==["1","22","100"])
"#,
    );
}

#[test]
fn conversion_failures_report_a_diagnostic_instead_of_saturating() {
    for (text, error) in [
        (r#"int("9223372036854775808")"#, "64-bit"),
        (r#"int("-9223372036854775809")"#, "64-bit"),
        (r#"int(float("9223372036854775807"))"#, "64-bit"),
        (r#"int(float("nan"))"#, "finite"),
        (r#"int(float("-inf"))"#, "finite"),
        (r#"abs(-9223372036854775808)"#, "overflow"),
        ("abs(true)", "bool"),
        ("abs()", "one argument"),
        ("int(0,2)", "string"),
        ("int((),base:10)", "string"),
        ("int(3,4,base:2)", "duplicate"),
        ("int(base:16)", "value"),
        (r#"int("0_1",0)"#, "integer literal"),
        (r#"int("0x__5",16)"#, "integer literal"),
        (r#"int("0x_",0)"#, "integer literal"),
        (r#"int("0b001_")"#, "integer literal"),
        (r#"int("1",37)"#, "base"),
        (r#"int("1",true)"#, "base"),
        ("bool(0,1)", "one argument"),
        ("float(())", "float"),
        (r#"float("1_e2")"#, "literal"),
        (r#"float("1e+_2")"#, "literal"),
        (r#"float("in_f")"#, "literal"),
    ] {
        let reason = run(text).unwrap_err();
        assert!(reason.contains(error), "{text}: {reason:?}");
    }
}

#[test]
fn conversion_names_can_be_shadowed_without_changing_type_annotations() {
    check(
        r#"
let parse = int
let int = |x: int| x + 5
let float = |x: float| x * 2
fn abs(x: int) -> int: -x
let result:int = int(parse("2"))
assert(result==7 && float(2)==4.0 && abs(2)==-2)
"#,
    );
}
