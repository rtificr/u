mod common;

use common::cli;

#[test]
fn every_engine_prints_zero_or_more_scalars_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let source = "print(); print(1, true, 2.5, ()); print(3)";
    for engine in ["interpreter", "bytecode", "auto"] {
        let result = cli(tmp.path(), &["run", "--engine", engine, "-c", source]);
        assert!(result.ok, "{engine}: {}", result.err);
        assert_eq!(result.out, "\n1 true 2.5 ()\n3\n", "{engine}");
    }
}

#[test]
fn formatting_spreads_and_callbacks_use_one_contract() {
    let tmp = tempfile::tempdir().unwrap();
    let source = r#"
print(11)
let emit = print
emit("epoch", 3, sep: "=", end: "  ", flush: true)
let options = {"sep": "/", "end": "!"}
emit(...range(3), ...:options)
print(end: "🌱\n")
print((1, 2))
print(...(1, 2), ...:{"sep": "*", "flush": true})
let pair: fn(int, str) -> () = print
pair(3, "items")
fn invoke(emit: fn() -> ()) { emit() }
invoke(print)
let dynamic: any = print
dynamic("done", end: "")
"#;
    for engine in ["interpreter", "auto"] {
        let result = cli(tmp.path(), &["run", "--engine", engine, "-c", source]);
        assert!(result.ok, "{engine}: {}", result.err);
        assert_eq!(
            result.out, "11\nepoch=3  0/1/2!🌱\n(1, 2)\n1*2\n3 items\n\ndone",
            "{engine}"
        );
    }
    // Fallback is decided before the first print. Strict mode rejects
    // this program outright, without producing the prefix.
    let strict = cli(tmp.path(), &["run", "--engine", "bytecode", "-c", source]);
    assert!(!strict.ok && strict.out.is_empty(), "{}", strict.err);
    assert!(strict.err.contains("requires the interpreter"));
}

#[test]
fn failed_calls_do_not_emit_partial_lines_or_repeat_prior_effects() {
    let tmp = tempfile::tempdir().unwrap();
    for (source, expected, reason) in [
        ("print(2, end: false)", "", "expected type str"),
        ("print(1, 1 / 0)", "9\n", "division by zero"),
        ("let f: any = print; f(2, sep: 1)", "9\n", "expected str"),
        (
            "let opts: any = {\"flush\": 1}; print(2, ...:opts)",
            "9\n",
            "expected bool",
        ),
        (
            "let opts = {\"label\": \"x\"}; print(2, ...:opts)",
            "9\n",
            "unknown named",
        ),
        (
            "let opts = {\"sep\": \"x\"}; print(2, sep: \"\", ...:opts)",
            "9\n",
            "duplicate named",
        ),
    ] {
        let code = format!("print(9); {source}");
        let result = cli(tmp.path(), &["run", "-c", &code]);
        assert!(
            !result.ok && result.err.contains(reason),
            "{source}: {}",
            result.err
        );
        assert_eq!(result.out, expected, "{source}");
    }
}
