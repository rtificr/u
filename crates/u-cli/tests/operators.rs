//! 8 x 23 x 8. The expected table is independent of the checker and runtime.
mod common;
use std::fs;
use u_project::{Overlays, analyze};
use u_runtime::{Engine, Interpreter};

const LEFT: [&str; 8] = ["3", "3.0", "true", "\"x\"", "()", "[1]", "(1,2)", "Some(1)"];
const RIGHT: [&str; 8] = [
    "2", "2.0", "false", "\"y\"", "()", "[1]", "(1,2)", "Some(1)",
];
const OPS: [&str; 23] = [
    "+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">=", "&&", "||", "**", "@", "//", "&",
    "|", "^", "<<", ">>", "in", "not in",
];

fn expected(left: usize, op: &str, right: usize) -> Option<&'static str> {
    if matches!(op, "in" | "not in") {
        let legal = (left < 2 && matches!(right, 5 | 6)) || (left == 3 && right == 3);
        return legal.then_some(if op == "in" { "false" } else { "true" });
    }
    if left < 2 && right < 2 {
        return Some(match op {
            "+" => "5",
            "-" => "1",
            "*" => "6",
            "/" if left == 0 && right == 0 => "1",
            "/" => "1.5",
            "%" | "//" => "1",
            "&" if left == 0 && right == 0 => "2",
            "|" if left == 0 && right == 0 => "3",
            "^" if left == 0 && right == 0 => "1",
            "<<" if left == 0 && right == 0 => "12",
            ">>" if left == 0 && right == 0 => "0",
            "**" => "9",
            "==" | "<" | "<=" => "false",
            "!=" | ">" | ">=" => "true",
            _ => return None,
        });
    }
    if op == "*" {
        // The left count is 3, the right count is 2. Only integers repeat.
        return match (left, right) {
            (0, 3) => Some("yyy"),
            (3, 0) => Some("xx"),
            (0, 5) => Some("[1, 1, 1]"),
            (5, 0) => Some("[1, 1]"),
            (0, 6) => Some("(1, 2, 1, 2, 1, 2)"),
            (6, 0) => Some("(1, 2, 1, 2)"),
            _ => None,
        };
    }
    if left != right {
        return None;
    }
    match (left, op) {
        (2, "&&" | "&") => Some("false"),
        (2, "||" | "|" | "^") => Some("true"),
        (3, "+") => Some("xy"),
        (3, "<" | "<=") => Some("true"),
        (3, ">" | ">=") => Some("false"),
        (5, "+") => Some("[1, 1]"),
        (6, "+") => Some("(1, 2, 1, 2)"),
        (2 | 3, "==") | (4..=7, "!=") => Some("false"),
        (2 | 3, "!=") | (4..=7, "==") => Some("true"),
        _ => None,
    }
}

#[test]
fn matrix_agrees_with_values_and_with_print() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("matrix.u");
    let mut printed = String::new();
    let mut output = String::new();
    let mut count = 0;
    let mut accepted = 0;
    for (i, left) in LEFT.iter().enumerate() {
        for op in OPS {
            for (j, right) in RIGHT.iter().enumerate() {
                count += 1;
                let expression = format!("{left} {op} {right}");
                let wrapped = format!("print({expression})");
                let want = expected(i, op, j);
                for text in [&expression, &wrapped] {
                    let graph =
                        analyze(&path, &Overlays::from([(path.clone(), text.clone())])).unwrap();
                    assert_eq!(
                        graph.problems.is_empty(),
                        want.is_some(),
                        "{text}\n{:?}",
                        graph.problems
                    );
                    let Some(want) = want.filter(|_| text == &expression) else {
                        continue;
                    };
                    accepted += 1;
                    let program = &graph.programs[&path];
                    for engine in [Engine::Auto, Engine::Interpreter] {
                        let mut interpreter = Interpreter::default();
                        interpreter.set_engine(engine);
                        let value = interpreter
                            .run(program, "matrix.u", text)
                            .unwrap_or_else(|e| panic!("{text}: {e}"));
                        assert_eq!(value.to_string(), want, "{text}");
                    }
                    printed.push_str(&wrapped);
                    printed.push('\n');
                    output.push_str(want);
                    output.push('\n');
                }
            }
        }
    }
    assert_eq!((count, accepted), (1472, 97));
    fs::write(path, printed).unwrap();
    let result = common::cli(dir.path(), &["run", "matrix.u"]);
    assert!(result.ok, "{}", result.err);
    assert_eq!(result.out, output);
}

#[test]
fn native_sequences_preserve_values_and_distinguish_empty_tuples_from_unit() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
let row = [7, 8]
let batch = 2 * [row]
batch[0][1] = 9
assert(row == [7, 8] && batch == [[7, 9], [7, 8]])
let counts = [{"seen": [0]}]
counts *= 2
counts[1]["seen"].append(2)
assert(counts[0]["seen"] == [0] && counts[1]["seen"] == [0, 2])
let tag = "λ🧪"
tag *= 2
assert(tag == "λ🧪λ🧪")
assert((-2) * tag == "" && len(row * 0) == 0)

let pair = ("train",) + (3,)
let fields: (str, int, str, int) = pair * 2
assert(fields == ("train", 3, "train", 3))
let n = -1
let empty = n * pair
assert(len(empty) == 0 && len(pair * 0) == 0)
assert(empty + pair == pair && pair + empty == pair)

class Label {}
impl Mul<str, str> for Label {
    fn mul(other: str) -> str: "label:" + other
}
assert(Label() * "cat" == "label:cat")
"#;
    for engine in ["auto", "interpreter"] {
        let result = common::cli(dir.path(), &["run", "--engine", engine, "-c", source]);
        assert!(result.ok, "{engine}: {}", result.err);
    }
}

#[test]
fn unpacking_repeated_callbacks_preserves_defaults_and_calling_conventions() {
    let dir = tempfile::tempdir().unwrap();
    let declarations = r#"
fn scale(value: int, /, *, factor: int = 2) -> int: value * factor
let first, second = (scale,) * 2
"#;
    let source = format!("{declarations}print(first(1), second(3, factor: 4))");
    let run = common::cli(dir.path(), &["run", "-c", &source]);
    assert!(run.ok, "{}", run.err);
    assert_eq!(run.out, "2 12\n");
    for (call, diagnostic) in [
        ("second(value: 1)", "positional-only"),
        ("first(1, 2)", "keyword-only"),
    ] {
        let source = format!("{declarations}{call}");
        let check = common::cli(dir.path(), &["check", "-c", &source]);
        assert!(
            !check.ok && check.err.contains(diagnostic),
            "{call}: {}",
            check.err
        );
    }
}

#[test]
fn sequence_errors_respect_the_static_and_dynamic_boundary() {
    let dir = tempfile::tempdir().unwrap();
    for (source, diagnostic) in [
        (r#"true * "x""#, "sequence repetition requires an int count"),
        ("[1] * 2.0", "sequence repetition requires an int count"),
        (
            "let p = (1, 2)\np += (3,)",
            "changes the length of a fixed tuple",
        ),
        (
            "let p = (1, 2)\np *= 0",
            "changes the length of a fixed tuple",
        ),
    ] {
        let check = common::cli(dir.path(), &["check", "-c", source]);
        assert!(
            !check.ok && check.err.contains(diagnostic),
            "{source}: {}",
            check.err
        );
    }
    for source in [
        r#"let n: any = true
print(n * "x")"#,
        "let n: any = 2.0\nprint([1] * n)",
    ] {
        let check = common::cli(dir.path(), &["check", "-c", source]);
        assert!(check.ok, "{source}: {}", check.err);
        let run = common::cli(dir.path(), &["run", "-c", source]);
        assert!(
            !run.ok && run.out.is_empty() && run.err.contains("invalid operands for Mul"),
            "{source}: {}",
            run.err
        );
    }
}

#[test]
fn oversized_repetition_fails_before_printing_a_result() {
    let dir = tempfile::tempdir().unwrap();
    // Include nested values and multibyte scalars in the copy budget.
    for source in [
        "print(len([[0]] * 500001))",
        "print(len(1000001 * (7,)))",
        r#"print(len("🧪" * 16777217))"#,
    ] {
        let result = common::cli(dir.path(), &["run", "-c", source]);
        assert!(
            !result.ok && result.out.is_empty(),
            "{source}: {}",
            result.out
        );
        assert!(
            result.err.contains("sequence result exceeds"),
            "{source}: {}",
            result.err
        );
    }
}
