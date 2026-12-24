mod common;
use common::cli;

#[test]
fn native_recovery_preserves_lexical_bindings_and_finally_control() {
    let temp = tempfile::tempdir().unwrap();
    let code = r#"
let event = "outer"
let trail = []
let value = try {
    try { raise "initial" } except as event {
        event = "edited"
        try { raise "inner" } except as e { trail.append(e) }
        raise
    } finally { trail.append("clean") }
} except as e: e
assert((event, value) == ("outer", "initial"))
fn cleanup(stop: bool) -> int {
    try { return 1 } finally {
        trail.append("exit")
        if stop { return 2 }
    }
}
assert(cleanup(false) == 1 && cleanup(true) == 2)
for i in range(9) {
    try {
        if i == 0: continue
        if i == 1: break
    } except {
        raise "transfers must bypass except"
    } finally { trail.append("step") }
}
assert(trail == ["inner", "clean", "exit", "exit", "step", "step"])
let chosen = if false: 1 else if true: 2 else: 3
let n = try: 18 / 0 except: chosen
let m = try { try { raise "a" } finally { raise "b" } } except as e: e
print((value, n, m))
"#;
    let result = cli(temp.path(), &["run", "-c", code]);
    assert!(result.ok, "{}", result.err);
    assert_eq!(result.out, "(initial, 2, b)\n");
}

#[test]
fn unhandled_failures_retain_original_source_and_never_skip_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let code = "fn fail() { raise \"model failed\" }\ntry { fail() } except { raise } finally { print(42) }";
    let result = cli(temp.path(), &["run", "-c", code]);
    assert!(!result.ok);
    assert_eq!(result.out, "42\n");
    assert!(
        result.err.contains("model failed") && result.err.contains("called"),
        "{}",
        result.err
    );
    let code = "try { print(1) } except { let v:int=false }";
    let result = cli(temp.path(), &["run", "-c", code]);
    assert!(!result.ok && result.out.is_empty(), "{}", result.err);
}

#[cfg(feature = "python")]
#[test]
fn python_failures_match_classes_and_never_consume_unrelated_u_errors() {
    let temp = tempfile::tempdir().unwrap();
    let code = r#"
use builtins
use json
use sys
let seen = []
let miss = try: json.loads("{bad}")
    except builtins.TypeError: 0
    except (builtins.KeyError, builtins.ValueError) as e { seen.append(e.msg); 42 }
    finally { seen.append("done") }
assert(miss == 42 && seen[-1] == "done")
try { sys.exit(29) } except builtins.SystemExit as e { assert(e.code == 29) }
try { raise "local" } except builtins.Exception { raise "wrong branch" } except as e { assert(e == "local") }
print(miss)
"#;
    let result = cli(temp.path(), &["run", "-c", code]);
    assert!(result.ok, "{}", result.err);
    assert_eq!(result.out, "42\n");
}

#[cfg(feature = "python")]
#[test]
fn uncaught_python_system_exit_propagates_after_finally() {
    let temp = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ulang"))
        .current_dir(temp.path())
        .env_remove("VIRTUAL_ENV")
        .env_remove("PYTHONPATH")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args([
            "run",
            "-c",
            r#"
use sys
use builtins
try {
    try: sys.exit(37) except builtins.SystemExit: raise
} finally {
    try: sys.exit(42) except: print("done")
}
"#,
        ])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(37),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "done");
}
