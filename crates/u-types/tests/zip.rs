//! Intrinsic zip uses ordinary argument rules but projects one type per input.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn analyze(source: &str) -> Analysis {
    let program =
        u_syntax::parse("zip.u", source).unwrap_or_else(|error| panic!("{source}\n{error}"));
    u_types::analyze(&program, "zip.u", source, &[], &HashMap::new())
}

fn checked(source: &str) -> Type {
    let analysis = analyze(source);
    assert!(
        analysis.errors.is_empty(),
        "{source}\n{:?}",
        analysis.errors
    );
    analysis.expr_types.last().unwrap().1.clone()
}

fn rejects(source: &str, expected: &str) {
    let analysis = analyze(source);
    assert!(
        analysis.errors.iter().any(|e| e.message.contains(expected)),
        "{source}\nexpected {expected}, got {:?}",
        analysis.errors
    );
}

#[test]
fn every_known_input_contributes_one_field_in_order() {
    for (source, expected) in [
        ("zip()", "Iterator<()>"),
        ("zip(strict:true)", "Iterator<()>"),
        ("zip(range(3))", "Iterator<(int,)>"),
        ("zip([true],\"x\")", "Iterator<(bool, str)>"),
        (
            "zip([1], [1.0], [true], \"a\", strict:false)",
            "Iterator<(int, float, bool, str)>",
        ),
        (
            "let z=zip; z(...([true],\"a\"),range(2),...:{\"strict\":true})",
            "Iterator<(bool, str, int)>",
        ),
        (
            "let args=([true],range(2)); zip(...args, ...[\"s\"])",
            "Iterator<(bool, int, str)>",
        ),
        (
            "zip({\"k\":1}, enumerate([true]), (n+1 for n in range(4)))",
            "Iterator<((str, int), (int, bool), int)>",
        ),
        (
            "use host; zip(host.values, [true], [1])",
            "Iterator<(any, bool, int)>",
        ),
        (
            "let items=[[1],[2]]; zip(...items,[false])",
            "Iterator<any>",
        ),
        (
            "let flags={\"strict\":true}; zip([true],...:flags)",
            "Iterator<(bool,)>",
        ),
        (
            "class A {}; impl Iterator<int> for A {fn next()->Option<int>:None}; zip(A(),[false])",
            "Iterator<(int, bool)>",
        ),
        (
            "let z=zip; [b for (a,b,c) in z(range(1), \"z\", [true], strict:true)]",
            "[str]",
        ),
    ] {
        assert_eq!(checked(source).to_string(), expected, "{source}");
    }
}

#[test]
fn fixed_positional_callback_projection_preserves_row_and_rejects_invalid_inputs() {
    checked(
        r#"
let zero:fn()->Iterator<()>=zip
let one:fn([int])->Iterator<(int,)>=zip
let two:fn(str,[bool])->Iterator<(str,bool)>=zip
let three:fn([int],str,[bool])->Iterator<(int,str,bool)>=zip
fn consume(f:fn(str,[bool],[int])->Iterator<(str,bool,int)>)->[(str,bool,int)]: collect(f("a",[true],[2]))
consume(zip)
let a=zero()
let b=one([3])
let c=two("b",[false])
let d=three([1],"x",[true])
"#,
    );
    rejects(
        "let cb:fn(int)->Iterator<(int,)>=zip",
        "positional callback",
    );
    rejects("let cb:fn([int])->Iterator<(str,)>=zip", "expected type");
    rejects(
        "let cb:fn([int])->Iterator<(int,)>=zip; cb([1],[2])",
        "arguments",
    );
}

#[test]
fn verify_each_source_even_after_open_spreads_and_accept_only_a_bool_keyword() {
    for (source, reason) in [
        ("zip([1],true)", "not iterable"),
        ("zip([1],[2],[false],3.0)", "not iterable"),
        ("zip(strict:1)", "expected type bool"),
        ("zip(...:{\"strict\":\"no\"})", "expected type bool"),
        ("zip(iterables:[[1]])", "unknown named"),
        ("zip(left:[1])", "unknown named"),
        ("zip(strict:false, ...:{\"strict\":true})", "duplicate"),
        ("let rows=[[1]]; zip(...rows,false)", "not iterable"),
        ("let nums=[1,2]; zip(...nums)", "not iterable"),
        (
            "let flags={\"strict\":0}; zip(...:flags)",
            "expected type bool",
        ),
        ("let z=zip; z([1],strict:1)", "expected type bool"),
        ("let wrong:[(int,bool)]=collect(zip([1]))", "expected type"),
        (
            "let wrong:Iterator<(int,str)>=zip([1],[true])",
            "expected type",
        ),
    ] {
        rejects(source, reason);
    }
}

#[test]
fn wide_zip_charges_the_normal_type_budget_and_caps_diagnostics() {
    let calls = |source: &str, count: usize| format!("zip({})", vec![source; count].join(","));
    let within = checked(&calls("[1]", 8190));
    let Type::Iterator(row) = within else {
        panic!()
    };
    assert!(matches!(*row, Type::Tuple(ref fields) if fields.len()==8190));
    rejects(&calls("[1]", 8191), "nesting or size limit");
    let analysis = analyze(&calls("1", 512));
    assert_eq!(analysis.errors.len(), 64);

    // A small nominal input can produce a wide item on every iteration.
    // Check the row budget while projecting a first-class callback too.
    let fields = vec!["int"; 256].join(",");
    let args = vec!["Wide"; 64].join(",");
    let source = format!(
        "class Wide {{}}; impl Iterator<({fields})> for Wide {{ fn next()->Option<({fields})>:None }}; let callback:fn({args})->Iterator<any>=zip"
    );
    rejects(&source, "positional callback");
}
