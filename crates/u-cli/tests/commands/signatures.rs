//! Check inferred call conventions through the public check and run commands.
use super::{Path, cli, fs, run_both};

fn rejects(dir: &Path, definitions: &str, cases: &[(&str, &str)]) {
    let setup = cli(dir, &["check", "--short", "-c", definitions]);
    assert!(setup.ok, "{}", setup.err);
    for (statement, diagnostic) in cases {
        let source = format!("{definitions}\n{statement}");
        let result = cli(dir, &["check", "--short", "-c", &source]);
        assert!(
            !result.ok && result.err.contains(diagnostic),
            "{statement}: expected {diagnostic:?}, got {:?}",
            result.err
        );
    }
}

#[test]
fn imported_pixel_transform_evaluates_defaults_only_on_demand() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("transforms.u"),
        r#"
let requests = 0
fn defaultPeak() -> float { requests += 1; 255.0 }
pub fn calls() -> int: requests
fn normalize(pixel: int, /, *, peak: float = defaultPeak()) -> float {
    float(pixel) / peak
}
pub let registry = [{"pixels": normalize}]
"#,
    )
    .unwrap();
    let access = r#"use transforms
let scale = transforms.registry[0]["pixels"]
let fixed: fn(int) -> float = scale"#;
    let calls = r#"
let batch: Iterator<float> = map(scale, [0, 255])
assert(transforms.calls() == 0)
assert(scale(1023, peak: 1023.0) == 1.0 && transforms.calls() == 0)
assert(next(batch) == 0.0 && transforms.calls() == 1)
assert(collect(batch) == [1.0] && transforms.calls() == 2)
assert(fixed(255) == 1.0 && transforms.calls() == 3)
"#;
    run_both(dir.path(), &format!("{access}{calls}"));
    rejects(
        dir.path(),
        access,
        &[
            ("scale(pixel: 255)", "positional-only"),
            ("scale(255, 255.0)", "keyword-only"),
            ("scale(...(255, 255.0))", "keyword-only"),
            ("scale(1, max: 1.0)", "unknown named argument"),
            ("fixed(255, peak: 255.0)", "positional arguments only"),
        ],
    );
}

#[test]
fn callbacks_keep_defaults_across_fields_references_and_iteration() {
    let dir = tempfile::tempdir().unwrap();
    run_both(
        dir.path(),
        r#"
fn twice(x: int, /, *, gain: int = 2) -> int: x * gain
fn triple(x: int, /, *, gain: int = 3) -> int: x * gain
class Pipeline {
    let first = twice
    let bias = 1
    fn adjust(x: int, /, *, gain: int = 2) -> int: x * gain + self.bias
}
let pipeline = Pipeline()
let stages = [pipeline.first]
let slot = &stages[0]
assert((*slot)(4) == 8)
*slot = triple
stages.append(pipeline.adjust)
pipeline.bias = 4
let (left, right) = stages
assert(left(2) == 6 && right(2) == 8)
let packed = (left, right)
let apply, update = packed
assert(apply(2, gain: 5) == 10 && update(2, gain: 5) == 14)
let scores: [int] = [f(3) for f in iter(stages)]
assert(scores == [9, 10])
for f in stages { assert(f(3, gain: 1) >= 3) }
"#,
    );
}

#[test]
fn stored_generic_callbacks_instantiate_fresh_types_on_every_call() {
    let dir = tempfile::tempdir().unwrap();
    run_both(
        dir.path(),
        r#"
fn identity<T>(value: T) -> T: value
fn repeat(text: str, *, n: int = 2) -> str: text * n
let functions = [identity]
let number: int = functions[0](7)
let word: str = functions[0]("go")
assert(number == 7 && word == "go")
let picked = identity(repeat)
assert(picked("a") == "aa" && picked("b", n: 3) == "bbb")
let wrapped = identity([identity])
let flag: bool = wrapped[0](true)
assert(flag)
"#,
    );
}

#[test]
fn a_variadic_scorer_supports_spreads_and_a_fixed_projection() {
    let dir = tempfile::tempdir().unwrap();
    let definitions = r#"
fn combine(head: int, /, *rest: int, scale: int = 2, **extras: int) -> int {
    let total = head
    for n in rest { total += n }
    for _, n in extras { total += n }
    total * scale
}
let ops = {"score": combine}
let fold: fn(int, int, int) -> int = ops["score"]
"#;
    let calls = r#"
assert(ops["score"](7) == 14)
assert(ops["score"](1, ...(2, 3), ...:{"scale": 3, "bonus": 4}) == 30)
assert(fold(1, 2, 3) == 12)
"#;
    run_both(dir.path(), &format!("{definitions}{calls}"));
    rejects(
        dir.path(),
        definitions,
        &[
            (r#"ops["score"](1, 2, "3")"#, "expected type int"),
            (r#"ops["score"](1, bonus: "3")"#, "expected type int"),
            ("fold(1)", "expected 3 arguments"),
        ],
    );
}

#[test]
fn stored_prelude_functions_and_bound_methods_preserve_their_options() {
    let dir = tempfile::tempdir().unwrap();
    run_both(
        dir.path(),
        r#"
let reducers = {"total": sum}
let joins = [zip]
let transforms = (map, "a:b:c".split)
let pairs: Iterator<(int, str)> = joins[0]([1, 2], ["a", "b"], strict: true)
assert(collect(pairs) == [(1, "a"), (2, "b")])
let rows = transforms[0](|x, y| x + y, [1, 2], [3, 4], strict: true)
assert(reducers["total"](rows, start: 1) == 11)
assert(transforms[1](sep: ":", maxsplit: 1) == ["a", "b:c"])
"#,
    );
}

#[test]
fn every_possible_target_must_accept_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let definitions = r#"
fn scale(x: int, *, factor: int = 2) -> int: x * factor
fn offset(x: int, *, bias: int = 1) -> int: x + bias
fn required(x: int, *, factor: int) -> int: x * factor
fn adjust(x: int, step: int = 1) -> int: x + step
let transforms = [scale, offset]
let fixed: [fn(int) -> int] = [scale, offset]
let pair: [fn(int, int) -> int] = [adjust]
let mandatory = (required,)
let stages = [scale]
"#;
    let calls = r#"
let scores: [int] = [f(3) for f in transforms]
assert(scores == [6, 4])
fixed[0] = offset
assert(fixed[0](3) == 4)
assert(pair[0](2, 3) == 5)
assert(mandatory[0](2, factor: 4) == 8)
"#;
    run_both(dir.path(), &format!("{definitions}{calls}"));
    rejects(
        dir.path(),
        definitions,
        &[
            (
                "for f in transforms { f(1, factor: 3) }",
                "unknown named argument",
            ),
            ("mandatory[0](1)", "missing required keyword-only"),
            ("mandatory[0](1, 2)", "keyword-only"),
            ("map(mandatory[0], [1])", "positional callback"),
            (
                "let f: fn(int) -> int = mandatory[0]",
                "positional callback",
            ),
            ("fixed[0](x: 1)", "positional arguments only"),
            ("pair[0](1)", "expected 2 arguments"),
            ("stages[0] = offset", "keyword label"),
            ("stages[0] = required", "defaults"),
        ],
    );
}
