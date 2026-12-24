mod common;
use common::{Output, cli, cli_with_stdin};
use std::{fs, path::Path};

fn repl(dir: &Path, source: &str) -> Output {
    cli_with_stdin(dir, &["repl"], source.as_bytes())
}

#[test]
fn piped_sessions_keep_functions_and_mutation_without_replaying_effects() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"
print("once")
let count = 0
fn next() -> int {
    count += 1
    count
}
:type next()
:type print("not evaluated")
count
next()
next()
count += 40
count
fn add(a: int, b: int = 1) -> int: a + b
add(...[10, 20])
:type [add(x) for x in [1, 2, 3] if x > 1]
add(3); # suppress this result
:quit
print("after quit")
"#,
    );
    assert!(output.ok && output.err.is_empty(), "{}", output.err);
    assert_eq!(output.out, "once\nint\n()\n0\n1\n2\n42\n30\n[int]\n");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn generator_cursors_suspend_across_submissions_and_type_queries() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"
let base = 1
fn* numbers(n: int) -> Iterator<int> {
    yield base
    base += 1
    yield from range(base, base + n)
}
:type numbers(2)
let stream = numbers(2)
base = 10
:type stream.next()
stream.next()
base = 20
:type collect(stream)
collect(stream)
stream.next()
base
"#,
    );
    assert!(output.ok && output.err.is_empty(), "{}", output.err);
    assert_eq!(
        output.out,
        "Iterator<int>\nOption<int>\nSome(10)\n[int]\n[21, 22]\nNone\n21\n"
    );
}

#[test]
fn a_failed_generator_pull_does_not_replay_or_poison_the_repl() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"
let visits = 0
fn* fail(d: int) -> Iterator<int> {
    visits += 1
    yield 7
    yield 12 / d
}
let stream = fail(0)
visits
stream.next()
stream.next()
stream.next()
visits
"#,
    );
    assert!(
        !output.ok && output.err.contains("division by zero"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "0\nSome(7)\nNone\n1\n", "{}", output.err);
}

#[test]
fn multiline_input_treats_comments_and_strings_as_data_and_supports_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"
print("} # [") # unmatched (
let message = "start
with ) # escaped \" quote
end"
message
let values = [
    20,
    22
]
values[0] +
    values[1]
:type (
    values[0] * 2
)
if true {
    print("cancelled")
:cancel
values[1]"#,
    );
    assert!(output.ok, "{}", output.err);
    assert_eq!(
        output.out,
        "} # [\nstart\nwith ) # escaped \" quote\nend\n42\nint\n22\n"
    );
    let unfinished = repl(tmp.path(), "if true {\n print(1)\n");
    assert!(!unfinished.ok && unfinished.out.is_empty() && unfinished.err.contains("incomplete"));
}

#[test]
fn checking_is_atomic_and_expression_errors_allow_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"
let n = 10
print("skip"); let bad: int = "wrong"
let bad = 2
:type let y = 7
:type n; print(77)
if true {
    let broken = ?
    print("inside broken block")
}
n + bad
n / 0
n
"#,
    );
    assert!(!output.ok);
    assert_eq!(output.out, "12\n10\n", "{}", output.err);
    for message in [
        "expected type int",
        ":type expects one expression",
        "invalid token",
        "division by zero",
    ] {
        assert!(output.err.contains(message), "{message}\n{}", output.err);
    }
}

#[test]
fn failed_initializers_keep_completed_statements_and_never_repeat_effects() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"
let count = 0
fn next() -> int { count += 1; count }
print("before"); let old = next(); let failed = next() / 0; let skipped = next(); print("never")
:type failed
:type skipped
let failed = next() / 0
let failed = old + 38
let skipped = count
failed + skipped
let saved = next(); 1 / 0; let ghost = next()
:type ghost
let ghost = 2
saved + ghost
count
"#,
    );
    assert!(
        !output.ok && !output.err.contains(":reset"),
        "{}",
        output.err
    );
    assert_eq!(
        output.err.matches("division by zero").count(),
        3,
        "{}",
        output.err
    );
    for name in ["failed", "skipped", "ghost"] {
        assert!(
            output.err.contains(&format!("unknown variable `{name}`")),
            "{}",
            output.err
        );
    }
    assert_eq!(output.out, "before\n42\n6\n4\n", "{}", output.err);
}

#[test]
fn failed_unpacking_leaves_no_partial_names_and_old_references_stay_live() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"
let count = 1
let ref_count = &count
let pair = [41]
let (first, second) = pair
const broken = count / 0
let (first, second) = [pair[0], count]
let broken = first + second
*ref_count = broken
count
"#,
    );
    assert!(
        !output.ok && output.err.contains("unpack") && output.err.contains("division by zero"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "42\n", "{}", output.err);
}

#[test]
fn failed_import_groups_publish_no_aliases_but_keep_initialized_modules() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("adapters");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("good.u"),
        "print(\"loaded\")\npub let value = 40\n",
    )
    .unwrap();
    fs::write(
        dir.join("bad.u"),
        "print(\"attempted\")\npub let value = 1 / 0\n",
    )
    .unwrap();
    let output = repl(
        tmp.path(),
        "let saved = 2\nuse adapters.{good, bad}\n:type good\nlet bad = saved\nuse adapters.good\ngood.value + bad\n",
    );
    assert!(
        !output.ok
            && output.err.contains("division by zero")
            && output.err.contains("unknown variable `good`"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "loaded\nattempted\n42\n", "{}", output.err);
}

#[test]
fn a_failed_public_declaration_still_requires_explicit_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        "pub let failed = 1 / 0\nprint(1)\n:reset\nlet failed = 42\nfailed\n",
    );
    assert!(
        !output.ok && output.err.contains(":reset") && output.err.contains("division by zero"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "42\n");
}

#[cfg(feature = "python")]
#[test]
fn a_callback_escaping_a_failed_initializer_keeps_its_contracts_and_source() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("callbacks.py"),
        r#"
calls = 0
def remember(callback):
    global predict, calls
    predict = callback
    calls += 1
def apply(x):
    return predict(x)
"#,
    )
    .unwrap();
    let output = repl(
        tmp.path(),
        r#"use callbacks
let factor = 21
fn twice(n: int) -> int: n * 2
let result = if true {
    callbacks.remember(|x: int| twice(...[factor / x]))
    raise "rejected"
} else { 0 }
let result = "a different type"
result
callbacks.apply(1)
factor = 42
callbacks.apply(2)
callbacks.apply(0)
callbacks.calls
"#,
    );
    assert!(
        !output.ok && output.err.contains("rejected") && output.err.contains("division by zero"),
        "{}",
        output.err
    );
    assert!(output.err.contains("<repl>.u:5"), "{}", output.err);
    assert_eq!(
        output.out, "a different type\n42\n42\n1\n",
        "{}",
        output.err
    );
}

#[test]
fn a_separate_else_cannot_reinterpret_or_replay_a_previous_statement() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"
if true { print(1) }
else { print(2) }
print(3)
"#,
    );
    assert!(
        !output.ok && output.err.contains("previous submission"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "1\n3\n");
}

#[test]
fn project_imports_share_module_state_until_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert!(cli(dir, &["new", "app"]).ok);
    fs::write(
        dir.join("app/src/counter.u"),
        r#"
print("loaded")
let n = 0
pub fn advance() -> int { n += 1; n }
"#,
    )
    .unwrap();
    let output = repl(
        &dir.join("app"),
        r#"
use counter
counter.advance()
use counter as other
other.advance()
:reset
use counter
counter.advance()
"#,
    );
    assert!(output.ok && output.err.is_empty(), "{}", output.err);
    assert_eq!(output.out, "loaded\n1\n2\nloaded\n1\n");
}

#[test]
fn preflight_rejects_unsafe_imports_before_execution_and_keeps_the_session_usable() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("native.u"),
        "extern c \"unreviewed\" { fn test() -> int }\n",
    )
    .unwrap();
    fs::write(dir.join("probe.py"), "open('executed', 'w').close()\n").unwrap();
    let output = repl(dir, "let n = 42\nuse probe; print(1); use native\nn\n");
    assert!(
        !output.ok && output.err.contains("allow-unsafe-ffi"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "42\n");
    assert!(!dir.join("executed").exists());
    assert!(!cli(dir, &["repl", "--engine", "interpreter"]).ok);
    assert!(!cli(dir, &["repl", "--allow-unsafe-ffi"]).ok);
    let help = repl(dir, ":help\n");
    assert!(help.ok && help.out.contains(":type") && help.out.contains(":reset"));
}

#[cfg(feature = "python")]
#[test]
fn python_modules_callbacks_and_object_state_survive_across_submissions() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("model.py"),
        r#"
values = []
def register(callback):
    global predict
    predict = callback
def step(x):
    values.append(predict(x))
    return sum(values)
"#,
    )
    .unwrap();
    let output = repl(
        tmp.path(),
        r#"
use model
let factor = 2
fn predict(x: int) -> int: x * factor
model.register(predict)
model.step(5)
factor = 4
:type model.step(11)
model.step(8)
model.values
"#,
    );
    assert!(output.ok && output.err.is_empty(), "{}", output.err);
    assert_eq!(output.out, "10\nany\n42\n[10, 32]\n");
    let args = ["repl", "--python-env", "missing"];
    let lazy = cli_with_stdin(tmp.path(), &args, b"1 + 1\n");
    assert!(lazy.ok && lazy.out == "2\n", "{}", lazy.err);
    let error = cli_with_stdin(tmp.path(), &args, b"use model\n");
    assert!(
        !error.ok && error.err.contains("compatible Python"),
        "{}",
        error.err
    );
}

#[cfg(feature = "python")]
#[test]
fn a_changed_module_cannot_be_combined_with_its_cached_values() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("lib.u"), "pub let n = 1\n").unwrap();
    fs::write(
        dir.join("rewrite.py"),
        "def update():\n    with open('lib.u', 'w') as f: f.write('pub let n = 2\\n')\n",
    )
    .unwrap();
    let output = repl(
        dir,
        "use lib\nlib.n\nuse rewrite\nrewrite.update()\nlib.n\n:reset\nuse lib\nlib.n\n",
    );
    assert!(
        !output.ok && output.err.contains("changed") && output.err.contains(":reset"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "1\n2\n");
}

#[cfg(not(feature = "python"))]
#[test]
fn a_standalone_repl_recovers_from_an_unavailable_import() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(tmp.path(), "use math\nlet math = 6\nmath * 7\n");
    assert!(!output.ok && output.err.contains("math"), "{}", output.err);
    assert_eq!(output.out, "42\n");
}

#[cfg(unix)]
#[test]
fn repl_never_reuses_an_existing_source_or_a_link_for_its_buffer() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("script.u"), "print(1)\n").unwrap();
    symlink("script.u", dir.join("<repl>.u")).unwrap();
    let output = repl(dir, "print(2)\n");
    assert!(!output.ok && output.out.is_empty() && output.err.contains("occupied"));
    assert_eq!(
        fs::read_to_string(dir.join("script.u")).unwrap(),
        "print(1)\n"
    );
}

#[test]
fn formatted_strings_balance_nested_fields_quotes_and_literal_braces() {
    let tmp = tempfile::tempdir().unwrap();
    let result = repl(
        tmp.path(),
        r###"
let n = 3
let loss = 0.125
f"start
{"# ] ) }"}
{f"nested {n=}"}
{loss:.4f} {{literal}}
:help
end"
f"inner {"a
b"} done"
:type f"next={
    n + 1
}"
f"value={
    n + 1
}"
f"discard {
:cancel
n
"###,
    );
    assert!(result.ok && result.err.is_empty(), "{}", result.err);
    assert_eq!(
        result.out,
        "start\n# ] ) }\nnested n=3\n0.1250 {literal}\n:help\nend\ninner a\nb done\nstr\nvalue=4\n3\n"
    );

    let invalid = repl(tmp.path(), "print(f\"bad {1?}\")\n42\n");
    assert!(!invalid.ok && !invalid.err.is_empty());
    assert_eq!(invalid.out, "42\n", "{}", invalid.err);
}

#[test]
fn pending_handlers_and_else_if_chains_execute_once() {
    let tmp = tempfile::tempdir().unwrap();
    let result = repl(
        tmp.path(),
        r#"
try {
    print("start")
    raise "failure"
}
except as error {
    print(error)
} finally {
    print("cleanup")
}
let n = 2
if n == 1 {
    print("one")
} else if n == 2 {
    print("two")
} else {
    print("other")
}
"#,
    );
    assert!(result.ok && result.err.is_empty(), "{}", result.err);
    assert_eq!(result.out, "start\nfailure\ncleanup\ntwo\n");
}

#[test]
fn a_malformed_field_cannot_split_a_block_into_executable_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"
if true {
    print(f"bad {1?}")
    print("inside rejected block")
}
print(f"bad {2:.2f")
print("after")
"#,
    );
    assert!(
        !output.ok && output.err.contains("invalid token"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "after\n", "{}", output.err);
}

#[test]
fn a_rejected_decorator_can_keep_its_callback_without_publishing_the_function() {
    let tmp = tempfile::tempdir().unwrap();
    let output = repl(
        tmp.path(),
        r#"let saved: [fn(int) -> int] = []
fn keep(f: fn(int) -> int) -> fn(int) -> int {
    saved.append(f)
    raise "bad decorator"
}
@keep fn score(x: int) -> int: x + 1
fn score(x: int) -> int: x * 2
saved[0](41)
score(22)
"#,
    );
    assert!(
        !output.ok && output.err.contains("bad decorator"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "42\n44\n", "{}", output.err);
}

#[test]
fn a_partial_mod_group_requires_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("one.u"), "print(\"loaded\")\n").unwrap();
    fs::write(dir.join("two.u"), "1 / 0\n").unwrap();
    let output = repl(dir, "mod {one, two}\nprint(1)\n:reset\nlet one = 42\none\n");
    assert!(
        !output.ok && output.err.contains(":reset") && output.err.contains("division by zero"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "loaded\n42\n", "{}", output.err);
}

#[cfg(feature = "python")]
#[test]
fn failed_imports_still_pin_source_used_by_live_callbacks() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("broken.u"), "pub let value = 1 / 0\n").unwrap();
    fs::write(
        dir.join("fix.py"),
        "def update():\n    with open('broken.u', 'w') as f: f.write('pub let value = 42\\n')\n",
    )
    .unwrap();
    let output = repl(
        dir,
        "use fix\nuse broken\nfix.update()\nuse broken\nprint(1)\n:reset\nuse broken\nbroken.value\n",
    );
    assert!(
        !output.ok
            && output.err.contains("division by zero")
            && output.err.contains("changed")
            && output.err.contains(":reset"),
        "{}",
        output.err
    );
    assert_eq!(output.out, "42\n", "{}", output.err);
}

#[test]
fn raw_prompt_input_is_one_submission_even_when_it_contains_repl_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let result = repl(
        tmp.path(),
        r####"
let value = 42
let prompt = rf'''User: "hello"
:quit
# }} ] )
assistant: {value:04} \d+ {{literal}}'''
print(prompt)
:type R"""first
:reset
last"""
let nested = f'''{f"#{value}"} {len('abc')}'''
nested
r"^a\tb$"
let invalid = r'''unfinished
:cancel
value
"####,
    );
    assert!(result.ok && result.err.is_empty(), "{}", result.err);
    assert_eq!(
        result.out,
        "User: \"hello\"\n:quit\n# } ] )\nassistant: 0042 \\d+ {literal}\nstr\n#42 3\n^a\\tb$\n42\n"
    );
    let error = repl(tmp.path(), "print('bad\\q')\nprint('still running')\n");
    assert!(
        !error.ok && error.err.contains("invalid string escape"),
        "{}",
        error.err
    );
    assert_eq!(error.out, "still running\n");
    let unclosed = repl(tmp.path(), "let pending = F'''{1 + 2}\nprint(0)\n");
    assert!(!unclosed.ok && unclosed.out.is_empty(), "{}", unclosed.err);
}

#[test]
fn tuple_swaps_stage_all_writes_and_preserve_live_variables_after_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let result = repl(
        tmp.path(),
        r#"
let left, right = 1, 2
let live = &left
let calls = 0
fn mark(x: int) -> int { calls += 1; x }
left, right = right,
    left
(*live, right)
let previous = mark(3); let short = [mark(4)]; (left, right) = short; let skipped = mark(5)
:type skipped
let skipped = previous
(*live, right, calls)
left, right = mark(6), mark(1) / 0
(*live, right, calls)
left, right = mark(7), mark(8)
(*live, right, calls, skipped)
"#,
    );
    assert!(
        !result.ok && !result.err.contains(":reset"),
        "{}",
        result.err
    );
    for message in ["unpack", "unknown variable `skipped`", "division by zero"] {
        assert!(result.err.contains(message), "{message}\n{}", result.err);
    }
    assert_eq!(
        result.out, "(2, 1)\n(2, 1, 2)\n(2, 1, 4)\n(7, 8, 6, 3)\n",
        "{}",
        result.err
    );
}

#[test]
fn tuple_statements_continue_cancel_and_stay_silent() {
    let tmp = tempfile::tempdir().unwrap();
    let result = repl(
        tmp.path(),
        r#"
fn swap(a: int, b: int) -> (int, int) { return b, a }
let pair =
    3, 4
let left, right = pair
left, right = 100,
:cancel
(left, right) =
    swap(left, right)
pair = left,
    right
pair
let all: [int] = []
...all, right = [1, 2, 3]
(all, right)
"#,
    );
    assert!(result.ok && result.err.is_empty(), "{}", result.err);
    assert_eq!(result.out, "(4, 3)\n([1, 2], 3)\n");
}
