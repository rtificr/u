mod common;
#[path = "commands/signatures.rs"]
mod signatures;
#[path = "commands/streams.rs"]
mod streams;
#[path = "commands/style.rs"]
mod style;

use common::cli;
use std::{fs, path::Path};

fn run_both(dir: &Path, source: &str) {
    for engine in ["auto", "interpreter"] {
        let result = cli(dir, &["run", "--engine", engine, "-c", source]);
        assert!(result.ok, "{engine}: {}\n{source}", result.err);
        assert!(result.out.is_empty(), "{engine}: {}", result.out);
    }
}

fn project(dir: &Path) {
    let created = cli(dir, &["new", "demo-app"]);
    assert!(created.ok, "{}", created.err);
    assert!(!cli(dir, &["new", "demo-app"]).ok);
    assert!(!cli(dir, &["new", "../outside"]).ok);
}

#[test]
fn scaffolding_produces_a_checked_runnable_formatted_project() {
    let temp = tempfile::tempdir().unwrap();
    project(temp.path());
    let dir = temp.path().join("demo-app");
    for cmd in ["check", "test", "run"] {
        let result = cli(&dir, &[cmd]);
        assert!(result.ok, "{cmd} {}", result.err);
        if cmd == "run" {
            assert_eq!(result.out, "Hello from U!\n");
        }
    }
    assert!(cli(&dir, &["fmt", "--check"]).ok);
}

#[test]
fn selected_and_all_tests_have_independent_status_and_a_summary() {
    let temp = tempfile::tempdir().unwrap();
    project(temp.path());
    let dir = temp.path().join("demo-app");
    fs::write(dir.join("src/lib.u"), "pub let answer = 42").unwrap();
    fs::write(dir.join("tests/a.u"), "print(\"bad\")\nassert(false)").unwrap();
    fs::write(
        dir.join("tests/z.u"),
        "use lib\nassert(lib.answer == 42)\nprint(\"good\")",
    )
    .unwrap();
    let one = cli(&dir, &["test", "tests/z.u"]);
    assert!(
        one.ok && one.err.contains("1 passed, 0 failed"),
        "{}",
        one.err
    );
    assert_eq!(one.out, "good\n");
    let all = cli(&dir, &["test"]);
    assert!(
        !all.ok && all.err.contains("2 passed, 1 failed"),
        "{}",
        all.err
    );
    assert_eq!(all.out, "bad\ngood\n");
}

#[test]
fn formatting_checks_are_dry_and_failed_batches_leave_every_input_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let script = dir.join("first.u");
    let interface = dir.join("second.ui");
    let code = "    print(\"two   \r\n lines\")   ";
    fs::write(&script, code).unwrap();
    fs::write(&interface, "module second  \nlet x: int").unwrap();
    let check = cli(dir, &["fmt", "--check", "."]);
    assert!(!check.ok && check.err.contains("first.u") && check.err.contains("second.ui"));
    assert_eq!(fs::read_to_string(&script).unwrap(), code);
    fs::write(&interface, "module second\nclass Truncated {").unwrap();
    assert!(!cli(dir, &["fmt", "."]).ok);
    assert_eq!(fs::read_to_string(&script).unwrap(), code);
    fs::write(&interface, "module second \nlet x: int").unwrap();
    assert!(cli(dir, &["fmt", "."]).ok);
    assert_eq!(
        fs::read_to_string(&script).unwrap(),
        "print(\"two   \r\n lines\")\n"
    );
    assert!(cli(dir, &["fmt", ".", "--check"]).ok);
}

#[test]
fn static_commands_never_import_or_link_foreign_code_and_run_preflights_native_policy() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("probe.py"), "open('executed', 'w').close()\n").unwrap();
    fs::write(
        dir.join("main.u"),
        "use probe\nprint(42)\nextern c \"unreviewed\" { fn test() -> int }\n",
    )
    .unwrap();
    for cmd in ["check", "fmt"] {
        assert!(cli(dir, &[cmd, "main.u"]).ok);
    }
    let run = cli(dir, &["run", "main.u"]);
    assert!(
        !run.ok && run.err.contains("allow-unsafe-ffi") && run.out.is_empty(),
        "{}",
        run.err
    );
    assert!(!dir.join("executed").exists());
}

#[test]
fn diagnostic_offsets_and_filenames_refer_to_the_original_dependency() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = "# π 🌱\npub let x: int = \"wrong\"";
    fs::write(dir.join("child.u"), source).unwrap();
    fs::write(dir.join("main.u"), "print(42)\nuse child\n").unwrap();
    let check = cli(dir, &["check", "--json", "main.u"]);
    let problems: Vec<serde_json::Value> = serde_json::from_str(&check.out).unwrap();
    assert!(!check.ok);
    let p = &problems[0];
    assert!(p["path"].as_str().unwrap().ends_with("child.u"));
    let start = p["start"].as_u64().unwrap() as usize;
    let end = p["end"].as_u64().unwrap() as usize;
    assert!(source[start..end].contains("wrong"), "{p}");
    let run = cli(dir, &["run", "main.u"]);
    assert!(!run.ok && run.out.is_empty(), "{}", run.err);
}

#[test]
fn all_core_sources_interfaces_and_examples_check_without_installed_wheels() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for path in ["examples", "stdlib/core", "stdlib/python/python.ui"] {
        let result = cli(&repo, &["check", path]);
        assert!(result.ok, "{path}\n{}", result.err);
    }
    assert_eq!(cli(&repo, &["run", "examples/fib.u"]).out, "89\n");
}

#[cfg(feature = "python")]
#[test]
fn python_sibling_imports_support_labels_and_both_modes_report_environment_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("nested")).unwrap();
    fs::write(
        dir.join("nested/helper.py"),
        "def scale(value, *, factor=1):\n    return value * factor\n",
    )
    .unwrap();
    fs::write(
        dir.join("nested/main.u"),
        "use helper.scale\nprint(scale(7, factor: 6))\n",
    )
    .unwrap();
    let run = cli(dir, &["run", "nested/main.u"]);
    assert!(run.ok, "{}", run.err);
    assert_eq!(run.out, "42\n");
    assert!(cli(dir, &["python-info"]).out.contains("CPython"));
    for args in [
        vec!["run", "--python-env", "missing", "nested/main.u"],
        vec!["python-info", "--python-env", "missing"],
    ] {
        let result = cli(dir, &args);
        assert!(
            !result.ok && result.err.contains("compatible Python"),
            "{}",
            result.err
        );
    }
}

#[cfg(not(feature = "python"))]
#[test]
fn python_free_mode_still_checks_dynamic_scripts_and_fails_at_the_import() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("main.u"), "use math\nprint(math.sqrt(16))").unwrap();
    assert!(cli(tmp.path(), &["check", "main.u"]).ok);
    let run = cli(tmp.path(), &["run", "main.u"]);
    assert!(!run.ok && run.err.contains("math"), "{}", run.err);
}

#[cfg(feature = "python")]
#[test]
fn argument_forwarding_and_argparse_preserve_the_script_exit_status() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("args.u"),
        r#"
use argparse
let parser = argparse.ArgumentParser()
parser.add_argument("--word", required: true)
let options = parser.parse_args()
print(options.word)
"#,
    )
    .unwrap();
    let success = cli(dir, &["run", "args.u", "--", "--word", "two words"]);
    assert!(success.ok, "{}", success.err);
    assert_eq!(success.out, "two words\n");
    let help = cli(dir, &["run", "args.u", "--", "--help"]);
    assert!(
        help.ok && help.out.contains("usage: args.u") && help.err.is_empty(),
        "{}\n{}",
        help.out,
        help.err
    );
    let bad = cli(dir, &["run", "args.u"]);
    assert!(
        !bad.ok && bad.err.contains("--word") && !bad.err.contains("Traceback"),
        "{}",
        bad.err
    );
}

#[test]
fn engine_flags_do_not_silently_switch_execution_paths() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("simple.u"), "false && (1 / 0 == 0)").unwrap();
    // Primitive print can be lowered. Indexing still needs the interpreter.
    fs::write(dir.join("call.u"), "print([42][0])").unwrap();
    for engine in ["bytecode", "interpreter", "auto"] {
        let simple = cli(dir, &["run", "--engine", engine, "simple.u"]);
        assert!(simple.ok, "{engine} {}", simple.err);
        for verb in ["run", "test"] {
            let call = cli(dir, &[verb, "--engine", engine, "call.u"]);
            if engine == "bytecode" {
                assert!(
                    !call.ok && call.err.contains("requires the interpreter"),
                    "{}",
                    call.err
                );
                assert!(call.out.is_empty());
            } else {
                assert!(call.ok, "{}", call.err);
                assert_eq!(call.out, "42\n");
            }
        }
    }
}

#[cfg(feature = "python")]
#[test]
fn local_python_module_and_its_interface_integrate_through_public_cli() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/python-local");
    let isolated = tempfile::tempdir().unwrap();
    for file in ["main.u", "readings.py", "readings.ui"] {
        fs::copy(dir.join(file), isolated.path().join(file)).unwrap();
    }
    let result = cli(isolated.path(), &["run", "main.u"]);
    assert!(result.ok, "{}", result.err);
    assert_eq!(result.out, "(average, 2)\n");
}

#[test]
fn json_checks_always_emit_one_array_including_discovery_errors() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    for arg in ["missing.u", ".", "manifest"] {
        if arg == "manifest" {
            fs::write(dir.join("u.toml"), "[package]\nname = 42").unwrap();
        }
        let mut args = vec!["check", "--json"];
        if arg != "manifest" {
            args.push(arg);
        }
        let result = cli(dir, &args);
        assert!(!result.ok);
        let problems: Vec<serde_json::Value> = serde_json::from_str(&result.out).unwrap();
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0]["severity"], "error");
        assert!(!problems[0]["message"].as_str().unwrap().is_empty());
        if arg == "manifest" {
            assert!(problems[0]["path"].as_str().unwrap().ends_with("u.toml"));
        }
    }
}

#[test]
fn optional_library_interfaces_check_positional_only_and_keyword_arguments_offline() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let main = include_str!("../../../examples/python-pytorch/main.u");
    let interface = r#"module torch
class Tensor {
    fn tolist() -> [[float]]
}
let float32: any
fn tensor(data: any, /, *, dtype: any = ...) -> Tensor
fn relu(input: Tensor, /) -> Tensor
fn allclose(input: Tensor, other: Tensor, /, *, atol: float = ...) -> bool
"#;
    fs::write(dir.join("torch.ui"), interface).unwrap();
    for valid in [
        main.to_owned(),
        main.replace(", dtype: torch.float32", ""),
        "use python\nlet empty = python.list()\npython.next(python.iter(empty), 42)".into(),
    ] {
        fs::write(dir.join("main.u"), valid).unwrap();
        let result = cli(dir, &["check", "main.u"]);
        assert!(result.ok, "{}", result.err);
    }
    for invalid in [
        main.replace("dtype:", "dypt:"),
        main.replace("dtype: ", ""),
        main.replace("torch.relu(", "torch.relu(input: "),
        main.replace("torch.relu(", "torch.unknown("),
        "use python\npython.next(iterator: 3)".into(),
    ] {
        fs::write(dir.join("main.u"), &invalid).unwrap();
        let result = cli(dir, &["check", "main.u"]);
        assert!(!result.ok, "{invalid}");
    }
}

#[cfg(feature = "python")]
#[test]
fn declared_results_and_callable_values_are_checked_on_return_from_python() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("reader.py"),
        "def get():\n    return 'wrong type'\n",
    )
    .unwrap();
    fs::write(dir.join("main.u"), "use reader\nprint(reader.get())").unwrap();
    for ty in ["int", "fn(int) -> int"] {
        fs::write(
            dir.join("reader.ui"),
            format!("module reader\nfn get() -> {ty}"),
        )
        .unwrap();
        let check = cli(dir, &["check", "main.u"]);
        assert!(check.ok, "{}", check.err);
        let run = cli(dir, &["run", "main.u"]);
        assert!(!run.ok && run.out.is_empty(), "{} {}", run.out, run.err);
    }
    fs::write(dir.join("reader.py"), "def get():\n    return object()\n").unwrap();
    let run = cli(dir, &["run", "main.u"]);
    assert!(!run.ok && run.out.is_empty(), "{} {}", run.out, run.err);
}

#[cfg(feature = "python")]
#[test]
fn python_stub_checks_and_runs_generic_batches_callbacks_and_tuples() {
    for mode in ["--static", "live"] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(
            dir.join("dataset.py"),
            r#"from __future__ import annotations
from typing import Callable, Generic, TypeVar
T = TypeVar("T")
R = TypeVar("R")
class Row:
    def __init__(self, key: str): self.key = key
    def label(self) -> str: return self.key
class Batch(Generic[T]):
    def __init__(self, rows: list[T]): self.rows = rows
    def get(self, i: int) -> T: return self.rows[i]
    def apply(self, f: Callable[[T], R]) -> list[R]:
        return [f(row) for row in self.rows]
def transform[T, R](rows: list[T], f: Callable[[T], R]) -> list[R]:
    return [f(row) for row in rows]
def sample(row: Row) -> tuple[Row, int]: return row, 7
def floated(pair: tuple[float, float]) -> bool:
    return all(type(x) is float for x in pair)
"#,
        )
        .unwrap();
        let mut args = vec!["python-stub", "dataset", "-o", "dataset.ui"];
        if mode == "--static" {
            args.push(mode);
        }
        let generated = cli(dir, &args);
        assert!(generated.ok, "{mode} {}", generated.err);
        let interface = fs::read_to_string(dir.join("dataset.ui")).unwrap();
        let main = dir.join("main.u");
        fs::write(
            &main,
            r#"use dataset
let batch = dataset.Batch([dataset.Row("alpha")])
let (row, index) = dataset.sample(batch.get(0))
let labels: Array<str> = batch.apply(|x| x.label())
let mapped: Array<str> = dataset.transform([row], |x| x.label())
assert(dataset.floated((1, 2)))
print(labels[0], index, mapped[0])
"#,
        )
        .unwrap();
        let check = cli(dir, &["check", "main.u"]);
        assert!(check.ok, "{mode} {}\n{interface}", check.err);
        let run = cli(dir, &["run", "main.u"]);
        assert!(run.ok, "{mode} {}\n{interface}", run.err);
        assert_eq!(run.out, "alpha 7 alpha\n");
        for bad in [
            "dataset.Batch([dataset.Row(\"a\")]).apply(|x| x.missing())",
            "dataset.transform([dataset.Row(\"a\")], |x| x.missing())",
            "dataset.floated((1, false))",
            "dataset.floated((1,))",
            "dataset.sample(dataset.Row(\"a\"))[0].missing()",
        ] {
            fs::write(&main, format!("use dataset\n{bad}\n")).unwrap();
            let result = cli(dir, &["check", "main.u"]);
            assert!(!result.ok, "{mode} accepted {bad}\n{interface}");
        }
    }
}

#[cfg(feature = "python")]
#[test]
fn python_stub_generates_a_checked_interface_and_never_replaces_user_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("tool.py"),
        r#"
print("package import noise")
def scale(value: int, /, *, by: int = 2) -> int:
    return value * by
def total(*values: int, **weights: int) -> int:
    return sum(values) + sum(weights.values())
"#,
    )
    .unwrap();
    let preview = cli(dir, &["python-stub", "tool"]);
    assert!(preview.ok, "{}", preview.err);
    assert!(preview.out.contains("module tool") && !preview.out.contains("noise"));
    assert!(
        preview.out.contains("fn scale") && preview.out.contains("fn total"),
        "{}",
        preview.out
    );
    assert!(!dir.join("tool.ui").exists());
    let python = u_project::python_interpreter(dir);
    let cmd = python.to_str().unwrap();
    let selected = cli(dir, &["python-stub", "tool", "--interpreter", cmd]);
    assert!(
        selected.ok && selected.out == preview.out,
        "{}",
        selected.err
    );
    for options in [
        vec!["--interpreter", "does-not-exist-python-command"],
        vec!["--interpreter", cmd, "--python-env", "."],
        vec!["--timeout", "0"],
    ] {
        let mut args = vec!["python-stub", "tool"];
        args.extend(options);
        let failed = cli(dir, &args);
        assert!(!failed.ok && failed.out.is_empty(), "{}", failed.err);
    }
    let generated = cli(dir, &["python-stub", "tool", "-o", "tool.ui"]);
    assert!(generated.ok, "{}", generated.err);
    let stub_path = dir.join("tool.ui");
    assert_eq!(fs::read_to_string(&stub_path).unwrap(), preview.out);
    assert!(cli(dir, &["fmt", "--check", "tool.ui"]).ok);
    let main = dir.join("main.u");
    fs::write(
        &main,
        "use tool\nassert(tool.scale(21) == 42)\nprint(tool.total(3, 8, x: 31))",
    )
    .unwrap();
    let check = cli(dir, &["check", "main.u"]);
    assert!(check.ok, "{}\n{}", check.err, preview.out);
    #[cfg(feature = "python")]
    {
        let run = cli(dir, &["run", "main.u"]);
        assert!(run.ok && run.out.contains("42"), "{} {}", run.out, run.err);
    }
    for call in [
        "scale(value: 1)",
        "scale(1, 3)",
        "scale(true)",
        "total(1, \"x\")",
        "total(a: \"x\")",
    ] {
        fs::write(&main, format!("use tool\ntool.{call}")).unwrap();
        assert!(!cli(dir, &["check", "main.u"]).ok, "{call} {}", preview.out);
    }
    fs::write(&stub_path, "kept").unwrap();
    fs::write(dir.join("tool.py"), "open('executed', 'w').close()\n").unwrap();
    for name in ["tool.ui", "wrong.ui", "tool.u"] {
        let result = cli(dir, &["python-stub", "tool", "-o", name]);
        assert!(!result.ok && result.out.is_empty(), "{}", result.err);
    }
    assert_eq!(fs::read_to_string(stub_path).unwrap(), "kept");
    assert!(!dir.join("executed").exists());
    for module in ["missing_ulang_fixture", "os..path", "os/name"] {
        let result = cli(dir, &["python-stub", module]);
        assert!(!result.ok && result.out.is_empty(), "{}", result.err);
    }
}

#[cfg(feature = "python")]
#[test]
fn python_stub_static_parses_explicit_sources_in_isolation_without_clobbering() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // The worker must import its own standard library, even with a local shadow.
    fs::write(
        dir.join("ast.py"),
        "open('shadow', 'w').close()\nraise RuntimeError()\n",
    )
    .unwrap();
    fs::write(
        dir.join("local.py"),
        r#"
open("executed", "w").close()
from absent_dependency import factory
def scale(value: int, /, *, by: int = open("default", "w")) -> int:
    return value * by
def later(value: factory()) -> str:
    raise AssertionError()
"#,
    )
    .unwrap();
    let python = u_project::python_interpreter(dir);
    let preview = cli(
        dir,
        &[
            "python-stub",
            "--static",
            "local",
            "--interpreter",
            python.to_str().unwrap(),
        ],
    );
    assert!(preview.ok, "{}", preview.err);
    assert!(preview.out.starts_with("module local"), "{}", preview.out);
    assert!(
        preview
            .out
            .contains("fn scale(value: int, /, *, by: int = ...) -> int"),
        "{}",
        preview.out
    );
    assert!(
        preview.out.contains("fn later(value: any) -> str"),
        "{}",
        preview.out
    );
    assert!(!preview.out.contains("open("));
    let destination = dir.join("local.ui");
    assert!(!destination.exists());
    let args = ["python-stub", "local", "--static", "-o", "local.ui"];
    let saved = cli(dir, &args);
    assert!(saved.ok && saved.out.is_empty(), "{}", saved.err);
    assert_eq!(fs::read_to_string(&destination).unwrap(), preview.out);
    assert!(cli(dir, &["fmt", "--check", "local.ui"]).ok);
    fs::write(
        dir.join("main.u"),
        "use local\nlet x: int = local.scale(3, by: 4)\n",
    )
    .unwrap();
    let check = cli(dir, &["check", "main.u"]);
    assert!(check.ok, "{}", check.err);
    fs::write(&destination, "preserve").unwrap();
    let again = cli(dir, &args);
    assert!(
        !again.ok && again.err.contains("refusing to replace"),
        "{}",
        again.err
    );
    assert_eq!(fs::read_to_string(&destination).unwrap(), "preserve");
    for name in ["shadow", "executed", "default", "__pycache__"] {
        assert!(!dir.join(name).exists(), "{name}");
    }
}

#[cfg(feature = "python")]
#[test]
fn python_stub_static_resolves_local_types_and_never_falls_back_to_import() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let pkg = dir.join("metrics");
    fs::create_dir(&pkg).unwrap();
    fs::write(pkg.join("py.typed"), "").unwrap();
    fs::write(
        pkg.join("__init__.py"),
        "open('parent', 'w').close()\nversion: str = '1'\n",
    )
    .unwrap();
    fs::write(
        pkg.join("ops.py"),
        "open('child', 'w').close()\ndef count(n: bool) -> bool: ...\nextra: int\n",
    )
    .unwrap();
    let parent = cli(dir, &["python-stub", "--static", "metrics"]);
    assert!(
        parent.ok && parent.out.contains("let version: str"),
        "{} {}",
        parent.err,
        parent.out
    );
    fs::write(pkg.join("ops.pyi"), "def count(n: int) -> int: ...\n").unwrap();
    let adjacent = cli(dir, &["python-stub", "--static", "metrics.ops"]);
    assert!(
        adjacent.ok
            && adjacent.out.contains("fn count(n: int) -> int")
            && adjacent.out.contains("let extra: int"),
        "{} {}",
        adjacent.err,
        adjacent.out
    );
    let stubs = dir.join("metrics-stubs");
    fs::create_dir(&stubs).unwrap();
    fs::write(stubs.join("ops.pyi"), "def count(n: float) -> int: ...\n").unwrap();
    let split = cli(dir, &["python-stub", "--static", "metrics.ops"]);
    assert!(
        split.ok && split.out.contains("fn count(n: float) -> int"),
        "{} {}",
        split.err,
        split.out
    );
    fs::write(stubs.join("__init__.pyi"), "version: str\n").unwrap();
    // A package attribute has no module of its own. A stdlib module is
    // importable but out of scope for a local declaration-only request.
    for module in ["metrics.version", "math"] {
        let missing = cli(dir, &["python-stub", "--static", module]);
        assert!(
            !missing.ok && missing.out.is_empty() && missing.err.contains("No local .pyi"),
            "{module}: {} {}",
            missing.err,
            missing.out
        );
    }
    fs::write(stubs.join("ops.pyi"), "def broken(\n").unwrap();
    let failed = cli(
        dir,
        &[
            "python-stub",
            "--static",
            "metrics.ops",
            "-o",
            "metrics/ops.ui",
        ],
    );
    assert!(
        !failed.ok && failed.out.is_empty() && failed.err.contains("SyntaxError"),
        "{}",
        failed.err
    );
    assert!(!pkg.join("ops.ui").exists());
    assert!(!dir.join("parent").exists() && !dir.join("child").exists());

    // The default mode still imports the real package, even when a local
    // stub exists. The two modes never implicitly switch to one another.
    let live = cli(dir, &["python-stub", "metrics.ops"]);
    assert!(live.ok, "{}", live.err);
    assert!(dir.join("parent").exists() && dir.join("child").exists());
}

#[cfg(feature = "python")]
#[test]
fn u_dependency_can_import_its_own_python_adapter_from_a_callback() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for project in ["app", "dep"] {
        fs::create_dir_all(dir.join(project).join("src")).unwrap();
    }
    fs::write(
        dir.join("app/u.toml"),
        "[package]\nname='app'\n[dependencies]\nother={path='../dep'}\n",
    )
    .unwrap();
    fs::write(dir.join("dep/u.toml"), "[package]\nname='other'").unwrap();
    fs::write(
        dir.join("dep/src/compute.u"),
        "pub fn run(n: int) -> int { use local_adapter; local_adapter.twice(n) }",
    )
    .unwrap();
    fs::write(
        dir.join("dep/src/local_adapter.py"),
        "def twice(n): return 2 * n",
    )
    .unwrap();
    fs::write(
        dir.join("dep/src/local_adapter.ui"),
        "module local_adapter\nfn twice(n: int) -> int",
    )
    .unwrap();
    fs::write(dir.join("app/src/main.u"), "use compute\nuse builtins\nuse python\nprint(python.list(builtins.map(compute.run, [21])))").unwrap();
    let result = cli(dir, &["run", "app/src/main.u"]);
    assert!(result.ok, "{}", result.err);
    assert_eq!(result.out, "[42]\n");
}

#[cfg(feature = "python")]
#[test]
fn compatible_automatic_and_explicit_environments_process_editable_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let info = cli(dir, &["python-info"]);
    let version = info
        .out
        .split_whitespace()
        .nth(1)
        .unwrap()
        .split('.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".");
    for (name, item) in [(".venv", 21), ("other env", 42), ("bad", 13)] {
        let root = dir.join(name);
        let site = if cfg!(windows) {
            root.join("Lib/site-packages")
        } else {
            root.join(format!("lib/python{version}/site-packages"))
        };
        let exe = u_project::environment_interpreter(&root);
        fs::create_dir_all(&site).unwrap();
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        // The linked interpreter executes the script, the virtual
        // executable is only exposed to Python as sys.executable.
        fs::write(exe, "").unwrap();
        let declared = if name == "bad" { "3.0" } else { &version };
        fs::write(
            root.join("pyvenv.cfg"),
            format!("version = {declared}.0\ninclude-system-site-packages = false\n"),
        )
        .unwrap();
        fs::create_dir_all(site.join("editable")).unwrap();
        fs::write(site.join("local.pth"), "editable\n").unwrap();
        fs::write(
            site.join("editable/fixture_values.py"),
            format!("VALUE = {item}"),
        )
        .unwrap();
    }
    fs::create_dir(dir.join("nested")).unwrap();
    fs::write(
        dir.join("nested/main.u"),
        "use fixture_values\nprint(fixture_values.VALUE)",
    )
    .unwrap();
    let automatic = cli(dir, &["run", "nested/main.u"]);
    assert!(automatic.ok, "{}", automatic.err);
    assert_eq!(automatic.out, "21\n");
    for verb in ["run", "test"] {
        let explicit = cli(dir, &[verb, "nested/main.u", "--python-env", "other env"]);
        assert!(explicit.ok, "{}", explicit.err);
        assert_eq!(explicit.out, "42\n");
        let rejected = cli(dir, &[verb, "nested/main.u", "--python-env", "bad"]);
        assert!(
            !rejected.ok && rejected.err.contains("compatible Python"),
            "{}",
            rejected.err
        );
    }

    project(dir);
    fs::copy(dir.join("nested/main.u"), dir.join("demo-app/tests/main.u")).unwrap();
    let suite = cli(dir, &["test", "demo-app", "--python-env", "other env"]);
    assert!(suite.ok && suite.out == "42\n", "{}", suite.err);
}

#[cfg(feature = "python")]
#[test]
fn whole_project_tests_use_project_assets_and_explicit_selections_keep_their_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    project(dir);
    let app = dir.join("demo-app");
    fs::write(app.join("fixture.txt"), "project").unwrap();
    fs::write(dir.join("fixture.txt"), "caller").unwrap();
    fs::write(
        app.join("tests/main.u"),
        "use pathlib\nprint(pathlib.Path(\"fixture.txt\").read_text())\n",
    )
    .unwrap();
    for run in [
        cli(dir, &["test", "demo-app"]),
        cli(&app.join("src"), &["test"]),
        cli(&app.join("tests"), &["test", ".."]),
    ] {
        assert!(run.ok && run.out == "project\n", "{} {}", run.out, run.err);
    }
    for path in ["demo-app/tests", "demo-app/tests/main.u"] {
        let run = cli(dir, &["test", path]);
        assert!(run.ok && run.out == "caller\n", "{path} {}", run.err);
    }
}

#[cfg(feature = "python")]
#[test]
fn sqlite_callbacks_json_and_dataclasses_work_dynamically_and_with_generated_interfaces() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("main.u"),
        include_str!("../../../examples/python-stdlib/main.u"),
    )
    .unwrap();
    let run = || {
        let output = cli(dir, &["run", "main.u"]);
        assert!(output.ok, "{}", output.err);
        assert_eq!(output.out, "{\"cubed\": 64, \"n\": 4}\n");
    };
    run();
    let python = u_project::python_interpreter(dir);
    for module in ["sqlite3", "json", "dataclasses"] {
        let output = cli(
            dir,
            &[
                "python-stub",
                module,
                "--interpreter",
                python.to_str().unwrap(),
                "-o",
                &format!("{module}.ui"),
            ],
        );
        assert!(output.ok, "{}", output.err);
    }
    run();
}

#[cfg(feature = "python")]
#[test]
fn explicit_host_types_use_real_bases_without_importing_during_check_or_running_hooks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("domain.py"),
        r#"
from pathlib import Path
Path('imported').touch()
def hook(*args):
    Path('unexpected_hook').touch()
    return True
class Meta(type):
    __instancecheck__ = hook
class Batch(metaclass=Meta): pass
class Item(Batch): pass
class Other:
    @property
    def __class__(self):
        hook()
        return Batch
def __getattr__(name):
    if name == "Missing": hook()
    raise AttributeError(name)
"#,
    )
    .unwrap();
    let check = |code: &str| cli(root, &["check", "-c", code]);
    let run = |code: &str| cli(root, &["run", "-c", code]);
    let main = r#"
use domain as d
use domain.{Item, Batch as B}
fn relay(x: d.Batch) -> B: x
let xs: [B] = [relay(Item())]
xs.push(d.Item())
print(len(xs))
"#;
    let checked = check(main);
    assert!(checked.ok, "{}", checked.err);
    assert!(!root.join("imported").exists());
    let good = run(main);
    assert!(good.ok, "{}", good.err);
    assert_eq!(good.out, "2\n");
    assert!(root.join("imported").is_file());
    for (source, diagnostic) in [
        (
            "fn f(x: d.Batch) -> any: x; f(d.Other())",
            "expected d.Batch",
        ),
        (
            "fn f(x: any) -> d.Batch: x; f(d.Other())",
            "expected d.Batch",
        ),
        ("let v: d.Batch=d.Other()", "expected d.Batch"),
        (
            "let v: [d.Batch]=[d.Item()]; v.push(d.Other())",
            "expected d.Batch",
        ),
        ("let v: d.Missing=d.Other()", "d.Missing"),
        ("use math.pi as PI; let v: PI=d.Item()", "not a class"),
    ] {
        let result = run(&format!("use domain as d; {source}"));
        assert!(
            !result.ok && result.err.contains(diagnostic),
            "{source}\n{}",
            result.err
        );
    }
    assert!(!root.join("unexpected_hook").exists());
}

#[cfg(feature = "python")]
#[test]
fn declared_interfaces_keep_opaque_host_types_for_factory_products() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("api.py"),
        "class Private: pass\ndef make(): return Private()\n",
    )
    .unwrap();
    fs::write(
        root.join("api.ui"),
        "module api\nclass Record {}\nfn make() -> Record\n",
    )
    .unwrap();
    for code in [
        "use api; fn f(x:api.Record) -> api.Record: x; f(api.make())",
        "use api; use api.make as load; let x:api.Record=load()",
    ] {
        let result = cli(root, &["run", "-c", code]);
        assert!(result.ok, "{code}\n{}", result.err);
    }
    let typo = cli(
        root,
        &["check", "-c", "use api; let x:api.Missing=api.make()"],
    );
    assert!(
        !typo.ok && typo.err.contains("unknown type"),
        "{}",
        typo.err
    );
}

#[cfg(feature = "python")]
#[test]
fn dictionary_update_accepts_python_mappings_and_does_not_publish_a_failing_stream() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("rows.py"),
        r#"
def pairs():
    yield ("a", 3)
    yield ["c", 4]
def broken():
    yield ("a", 99)
    raise LookupError("missing score")
"#,
    )
    .unwrap();
    let source = r#"
use rows
use builtins
use python
let scores: dict<str, float> = {}
let raw = python.keep({"a": 1, "b": 2})
scores.update(raw)
scores.update(rows.pairs())
assert(scores.items() == [("a", 3), ("b", 2), ("c", 4)])
assert(scores["a"] / 2 == 1.5)
assert(try { scores.update(rows.broken()); false } except builtins.LookupError { true })
assert(scores["a"] == 3)
scores.clear()
assert(raw["a"] == 1)
"#;
    let result = cli(temp.path(), &["run", "-c", source]);
    assert!(result.ok, "{}", result.err);
}

#[cfg(feature = "python")]
#[test]
fn generator_functions_share_cursor_state_with_python_and_keep_host_errors() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("windows.u"),
        include_str!("../../../examples/python-host/windows.u"),
    )
    .unwrap();
    let source = r#"
use builtins
use itertools
use operator
use python
use windows
let documents = python.iter([[0, 1], [], [2, 3, 4], [5]])
let stream = windows.pack(documents, 4)
let alias = stream
let first = python.list(itertools.islice(alias, 1))
assert(first == [([0, 1, 2, 3], [true, true, true, true])])
assert(stream.next() == Some(([4, 5, 0, 0], [true, true, false, false])))
assert(python.try_next(alias) == (false, ()))
fn* units() -> Iterator<()> {
    yield
    yield from [()]
}
let events = units()
assert(python.try_next(events) == (true, ()))
assert(events.next() == Some(()))
assert(python.try_next(events) == (false, ()))
fn* broken(error: any) -> Iterator<int> {
    yield 7
    raise error
}
let failure = builtins.LookupError("missing token")
let partial = broken(failure)
assert(python.next(partial) == 7)
let caught = try { python.next(partial); false } except builtins.LookupError as e { operator.is_(e, failure) }
assert(caught && partial.next() == None)
"#;
    for engine in ["auto", "interpreter"] {
        let result = cli(temp.path(), &["run", "--engine", engine, "-c", source]);
        assert!(result.ok, "{engine}: {}", result.err);
    }
}

#[cfg(feature = "python")]
#[test]
fn batched_accepts_python_indices_and_iterators_and_preserves_host_failures() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("inputs.py"),
        r#"
class Width:
    calls = 0
    def __index__(self):
        self.calls += 1
        return 2
def samples():
    yield from range(6)
def broken():
    yield 7
    raise LookupError("missing sample")
"#,
    )
    .unwrap();
    let source = r#"
use inputs
use builtins
use python
let width: inputs.Width = inputs.Width()
let source = inputs.samples()
let groups = batched(source, n: width)
let first = python.next(groups)
let skip = python.next(source)
let remaining = python.list(groups)
assert(width.calls == 1 && groups.next() == None)
let failed = batched(inputs.broken(), 2, strict: true)
let caught = try { failed.next(); false } except builtins.LookupError { true }
assert(caught && failed.next() == None)
print((first, skip, remaining))
"#;
    let result = cli(temp.path(), &["run", "-c", source]);
    assert!(result.ok, "{}", result.err);
    assert_eq!(result.out, "([0, 1], 2, [[3, 4], [5]])\n");
}

#[cfg(feature = "python")]
#[test]
fn python_index_callbacks_complete_before_borrowing_mutable_sequence_storage() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("offsets.py"),
        r#"
class Position:
    def __init__(self, get):
        self.get = get
    def __index__(self):
        return self.get()
class IntOnly:
    def __int__(self):
        return 1
class Big:
    def __index__(self):
        return 2**80
class Fail:
    def __index__(self):
        raise LookupError("no such row")
"#,
    )
    .unwrap();
    let source = r#"
use offsets
use builtins
let xs = [1, 2, 3, 4, 5]
fn shrink() -> int { xs.pop(); -1 }
let tail: offsets.Position = offsets.Position(shrink)
assert(xs[tail] == 4)
xs[tail] = 8
assert(xs == [1, 2, 8])
assert(xs[tail:] == [2])
xs[tail:] = [9, 10]
assert(xs == [9, 10])
assert(xs.remove(tail) == 9)
assert(len(xs) == 0)
let events: [int] = []
fn at(i: int) -> offsets.Position: offsets.Position(|| {
    events.push(i)
    i
})
let y = [0, 1, 2, 3, 4, 5]
assert(y[at(1):at(5):at(2)] == [1, 3])
assert(events == [2, 1, 5])
assert("🌊cat"[at(0)] == "🌊")
assert((4, 5)[at(-1)] == 5)
assert(collect(range(at(3), at(-1), at(-2))) == [3, 1])
assert(collect(enumerate(["a"], start: at(-9))) == [(-9, "a")])
y.insert(at(-1), 9)
assert(y.removeOption(at(-2)) == Some(9))
assert(events == [2, 1, 5, 0, -1, 3, -1, -2, -9, -1, -2])
let caught = 0
try { y[offsets.IntOnly()] = 0 } except builtins.TypeError { caught += 1 }
try { y[offsets.Big()] = 0 } except builtins.OverflowError { caught += 1 }
try { y[offsets.Fail():] = [0] } except builtins.LookupError { caught += 1 }
try { range(offsets.Fail()) } except builtins.LookupError { caught += 1 }
assert(caught == 4)
assert(y == [0, 1, 2, 3, 4, 5])
print("safe indices")
"#;
    let result = cli(root, &["run", "-c", source]);
    assert!(result.ok, "{}", result.err);
    assert_eq!(result.out, "safe indices\n");
    for invalid in [
        "let i:int=p",
        "fn f(i:int){}; f(p)",
        "let xs=[1]; xs.insert(0,p)",
        "range(1.5)",
        "let xs=[1]; xs[true]",
        "let xs=[1]; xs.insert(index: p, value: 3)",
    ] {
        let code = format!("use offsets; let p:offsets.Position=offsets.Position(|| 0); {invalid}");
        let result = cli(root, &["check", "-c", &code]);
        assert!(!result.ok, "{code}");
    }
}

#[test]
fn inferred_sums_keep_the_numeric_kind_of_the_actual_accumulator() {
    let temp = tempfile::tempdir().unwrap();
    let source = r#"
fn check(values: [float], expected: float) {
    let total = sum(values)
    assert((total + 1) / 2 == expected)
    assert((sum(values) + 1) / 2 == expected)
    let shifted = sum(values, start: 1)
    assert(shifted / 2 == expected)
    assert(sum(values, 1) / 2 == expected)
    let widened = sum(values, 1.0)
    assert(widened / 2 == sum(values, start: 1.0) / 2)
}
check([], 0.0)
check([2.0], 1.5)
let zero: [float] = []
let exact = sum(zero, 9007199254740993)
assert(exact == 9007199254740993)
let as_float: fn([float]) -> float = sum
assert((as_float(zero) + 1) / 2 == 0.5)
let seed = sum([], start: 1.0)
assert(seed / 2 == 0.5)
let stream = (1.0 for i in range(1))
let first = sum(stream)
let last = sum(stream)
assert(first / 2 == 0.5 && (last + 1) / 2 == 0)
let filtered = sum(x for x in [1.0] if x > 2.0)
assert((filtered + 1) / 2 == 0)
let mixed = [1, 2.5]
let before = sum(mixed)
mixed.pop()
let after = sum(mixed)
assert(before / 2 == 1.75 && after / 2 == 0 && sum(mixed) / 2 == 0)
let branch = if true: 3 else: 2.0
let from_branch = sum([branch])
assert(from_branch / 2 == 1 && sum([branch]) / 2 == 1)
let positional: [float] = []
let named: Dict<str, float> = {}
let a = sum([1], ...positional)
let b = sum([1], ...:named)
assert(a / 2 == 0 && b / 2 == 0)
positional.append(0.0)
named["start"] = 0.0
let c = sum([1], ...positional)
let d = sum([1], ...:named)
assert(c / 2 == 0.5 && d / 2 == 0.5)
"#;
    for engine in ["auto", "interpreter"] {
        let result = cli(temp.path(), &["run", "--engine", engine, "-c", source]);
        assert!(result.ok, "{engine}: {}", result.err);
    }
}

#[test]
fn export_pyi_keeps_generator_element_types_without_executing_the_body() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("streams.u"),
        r#"
pub fn* echo<T>(value: T) -> Iterator<T> {
    print("body sentinel")
    yield value
}
pub class Dataset {
    fn* samples(n: int = 3) -> Iterator<int> { yield from range(n) }
    fn* __iter__() -> Iterator<int> { yield from self.samples() }
}
impl fn*(n: int) -> Iterator<int> for Dataset { yield from self.samples(n) }
raise "initializer sentinel"
"#,
    )
    .unwrap();
    let output = cli(dir.path(), &["export-pyi", "streams.u"]);
    assert!(output.ok, "{}", output.err);
    for signature in [
        "def echo[T](value: T) -> _u_typing.Iterator[T]: ...",
        "def samples(self, n: _u_builtins.int = ...) -> _u_typing.Iterator[_u_builtins.int]: ...",
        "def __iter__(self) -> _u_typing.Iterator[_u_builtins.int]: ...",
        "def __call__(self, n: _u_builtins.int) -> _u_typing.Iterator[_u_builtins.int]: ...",
    ] {
        assert!(
            output.out.contains(signature),
            "{signature}\n{}",
            output.out
        );
    }
    assert!(!output.out.contains("sentinel"));
}

#[test]
fn export_pyi_checks_sources_without_loading_modules_or_copying_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("never.py"),
        "from pathlib import Path\nPath('executed').touch()\nraise AssertionError('imported')\n",
    )
    .unwrap();
    fs::write(
        root.join("model.u"),
        r#"
use never
let internal = "local sentinel"
pub const TITLE = "title sentinel"
pub fn adjust(x:int, /, *values:float, label:str="default sentinel", **options:bool)->int:x
pub let alias=adjust
pub fn passthrough<Item>(value:Item) -> Item:value
pub fn reserved(from:int)->int:from
pub fn yield(x:int)->int:x
pub let __name__=5
raise "initializer sentinel"
"#,
    )
    .unwrap();
    let printed = cli(root, &["export-pyi", "model.u"]);
    assert!(printed.ok, "{}", printed.err);
    assert!(
        printed.out.contains("def adjust(x:")
            && printed.out.contains(", /, *values:")
            && printed.out.contains(" = ..., **options:")
            && printed.out.contains("alias = adjust")
            && printed
                .out
                .contains("def passthrough[Item](value: Item) -> Item: ...")
            && printed.out.contains("def reserved(*args:")
            && printed.out.contains("__ulang__:"),
        "{}",
        printed.out
    );
    assert!(
        !printed.out.contains("sentinel")
            && !printed.out.contains("internal")
            && !printed.out.contains("def yield(")
            && !printed.out.contains("__name__:")
    );
    let saved = cli(root, &["export-pyi", "model.u", "-o", "shared.pyi"]);
    assert!(saved.ok && saved.out.is_empty(), "{}", saved.err);
    assert_eq!(
        fs::read_to_string(root.join("shared.pyi")).unwrap(),
        printed.out
    );
    assert!(!root.join("executed").exists());
    assert!(!root.join("__pycache__").exists());
}

#[test]
fn export_pyi_preserves_only_inferable_type_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("api.u"),
        r#"
use torch
class Hidden<T> { fn init(value:T) {} }
pub fn read<T>() -> T { raise "missing" }
pub fn pair<T, U>(x:T) -> (T, U) { raise "missing" }
pub fn opaque<T>(x:Hidden<T>) -> T { raise "missing" }
pub enum Either<L, R> { Left(L), Right(R) }
pub fn fallback(x:torch.Tensor, from:int) -> int:from
"#,
    )
    .unwrap();
    let result = cli(root, &["export-pyi", "api.u"]);
    assert!(result.ok, "{}", result.err);
    for signature in [
        "def read() -> _u_typing.Any:",
        "def pair[T](x: T) -> _u_builtins.tuple[T, _u_typing.Any]:",
        "def opaque(x: _u_typing.Any) -> _u_typing.Any:",
        "def Left[L](arg0: L, /) -> Either[L, _u_typing.Any]:",
        "def Right[R](arg0: R, /) -> Either[_u_typing.Any, R]:",
        "def fallback(*args: _u_typing.Any, **kwargs: _u_typing.Any) -> _u_builtins.int:",
    ] {
        assert!(
            result.out.contains(signature),
            "{signature} in {}",
            result.out
        );
    }
    assert!(!result.out.contains("torch"), "{}", result.out);
}

#[test]
fn export_pyi_never_overwrites_output_or_publishes_a_partial_graph() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("api.pyi"), "keep me").unwrap();
    fs::write(root.join("api.u"), "pub fn double(n:int)->int:n*2").unwrap();
    for target in ["api.pyi", "data.py", "api.u", "absent/api.pyi"] {
        let rejected = cli(root, &["export-pyi", "api.u", "-o", target]);
        assert!(!rejected.ok && rejected.out.is_empty(), "{target}");
    }
    assert_eq!(fs::read_to_string(root.join("api.pyi")).unwrap(), "keep me");
    assert!(!root.join("data.py").exists() && !root.join("absent").exists());
    fs::write(root.join("main.u"), "use api\npub let value = 10").unwrap();
    for (source, reason) in [
        ("pub let n:int = false", "int"),
        ("extern c \"m\" { fn cos(x:float)->float }", "extern C"),
        ("pub fn f(", "expected"),
    ] {
        fs::write(root.join("api.u"), source).unwrap();
        let failed = cli(root, &["export-pyi", "main.u", "--output", "main.pyi"]);
        assert!(
            !failed.ok && failed.err.contains(reason) && failed.out.is_empty(),
            "{source}: {}",
            failed.err
        );
        assert!(!root.join("main.pyi").exists());
    }
}

#[cfg(unix)]
#[test]
fn export_pyi_refuses_dangling_and_existing_destination_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("source.u"), "pub let n=1").unwrap();
    for (name, path) in [("dangling.pyi", "missing"), ("live.pyi", "source.u")] {
        symlink(path, root.join(name)).unwrap();
        let result = cli(root, &["export-pyi", "source.u", "-o", name]);
        assert!(
            !result.ok && result.err.contains("refusing to replace"),
            "{}",
            result.err
        );
        assert_eq!(fs::read_link(root.join(name)).unwrap(), Path::new(path));
    }
    assert_eq!(
        fs::read_to_string(root.join("source.u")).unwrap(),
        "pub let n=1"
    );
    assert!(!root.join("missing").exists());
}
