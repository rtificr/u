#![cfg(unix)]

use std::{
    io::{self, Write},
    process::{Command, Output, Stdio},
    sync::Mutex,
};

// Drop the reader before spawn. Even one short line must see EPIPE,
// independently of pipe capacity and process scheduling.
fn closed_pipe() -> Stdio {
    let (reader, writer) = io::pipe().unwrap();
    drop(reader);
    writer.into()
}

fn run(
    args: &[&str],
    input: &str,
    stdout: impl FnOnce() -> Stdio,
    stderr: impl FnOnce() -> Stdio,
) -> Output {
    // Another test spawning while we create and close a pipe can inherit
    // its reader, keeping a short write alive. Protect only descriptor setup
    // and spawn. The children can still run and wait concurrently.
    static SPAWN: Mutex<()> = Mutex::new(());
    let dir = tempfile::tempdir().unwrap();
    let mut child = {
        let _guard = SPAWN.lock().unwrap();
        Command::new(env!("CARGO_BIN_EXE_ulang"))
            .args(args)
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(stdout())
            .stderr(stderr())
            .spawn()
            .unwrap()
    };
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn quiet_pipe(args: &[&str], input: &str) {
    let out = run(args, input, closed_pipe, Stdio::piped);
    assert_eq!(out.status.code(), Some(141), "{args:?}: {out:?}");
    assert!(out.stderr.is_empty(), "{args:?}: {out:?}");
}

#[test]
fn cli_writes_stop_quietly_on_a_closed_pipe() {
    quiet_pipe(&["--help"], "");
    quiet_pipe(&["--version"], "");
    quiet_pipe(&["info"], "");
    quiet_pipe(&["info", "--json"], "");
    #[cfg(feature = "python")]
    quiet_pipe(&["python-info"], "");
    quiet_pipe(&["fmt", "-"], "let x=2");
    quiet_pipe(&["check", "--json", "-"], "1+2");
    quiet_pipe(&["run", "--echo", "-"], "1+2");
    for input in ["1+2", "print(42)", ":type 1", ":help"] {
        quiet_pipe(&["repl"], &format!("{input}\n:unknown\n"));
    }
}

#[test]
fn documentation_output_stops_quietly_on_a_closed_pipe() {
    quiet_pipe(&["doc", "--std", "Array.sort"], "");
    quiet_pipe(&["doc", "--std", "--json", "Array.sort"], "");
    quiet_pipe(&["doc", "--std", "--search", "deep copy"], "");
    quiet_pipe(&["doc", "--std", "--check"], "");
}

#[test]
fn native_print_errors_can_be_caught_and_rethrown() {
    for engine in ["interpreter", "bytecode", "auto"] {
        quiet_pipe(&["run", "--engine", engine, "-"], "print(42)");
    }
    quiet_pipe(
        &["run", "-"],
        &format!("print(\"{}\")", "x".repeat(200_000)),
    );
    let args = ["run", "-"];
    let caught = run(
        &args,
        "try { print(42) } except { () }",
        closed_pipe,
        Stdio::piped,
    );
    assert!(
        caught.status.success() && caught.stderr.is_empty(),
        "{caught:?}"
    );
    quiet_pipe(&args, "try { print(42) } except { raise }");
    quiet_pipe(&args, "print(42, end: \"\")");
    let caught = run(
        &args,
        "try { print(42, end: \"\", flush: true) } except { () }",
        closed_pipe,
        Stdio::piped,
    );
    assert!(
        caught.status.success() && caught.stderr.is_empty(),
        "{caught:?}"
    );
}

#[test]
fn unrelated_failures_keep_their_diagnostics_and_exit_status() {
    let message = "printing failed: Broken pipe (os error 32)";
    let out = run(
        &["run", "-"],
        &format!("assert(false, \"{message}\")"),
        closed_pipe,
        Stdio::piped,
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8(out.stderr).unwrap().contains(message));

    #[cfg(target_os = "linux")]
    for args in [&["run", "-"][..], &["info"][..]] {
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let input = if args[0] == "run" { "print(42)" } else { "" };
        let out = run(args, input, || full.into(), Stdio::piped);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(String::from_utf8(out.stderr).unwrap().contains("failed"));
    }
}

#[test]
fn closed_stderr_does_not_panic_during_reporting() {
    for args in [&["check", "--short", "-"][..], &["run", "-"], &["repl"]] {
        let out = run(args, "unknown\n", Stdio::null, closed_pipe);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
    }
}
