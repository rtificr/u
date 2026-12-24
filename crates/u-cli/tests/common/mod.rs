use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct Output {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

/// Exercise the shipped entry point. File-backed output cannot fill a pipe
/// while we wait, even for large source diagnostics.
pub fn cli(dir: &Path, args: &[&str]) -> Output {
    cli_with_stdin(dir, args, &[])
}

pub fn cli_with_stdin(dir: &Path, args: &[&str], input: &[u8]) -> Output {
    cli_with_env(dir, args, input, &[])
}

pub fn cli_with_env(dir: &Path, args: &[&str], input: &[u8], env: &[(&str, &Path)]) -> Output {
    let stdin = if input.is_empty() {
        Stdio::null()
    } else {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(input).unwrap();
        file.rewind().unwrap();
        file.into()
    };
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let start = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ulang"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env_remove("VIRTUAL_ENV")
        .env_remove("ULANG_WORKSPACE_ROOT")
        .env_remove("PYTHONPATH")
        .envs(env.iter().copied())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(stdin)
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .unwrap();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("timeout running ulang {args:?} in {}", dir.display());
        }
        thread::sleep(Duration::from_millis(2));
    };
    let capture = |file: &mut fs::File| {
        file.seek(SeekFrom::Start(0)).unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        text.replace("\r\n", "\n")
    };
    let out = capture(&mut stdout);
    let err = capture(&mut stderr);
    assert!(
        matches!(status.code(), Some(0..=2))
            && !err.contains("panicked at")
            && !err.contains("stack overflow"),
        "{args:?}: {status}\n{err}"
    );
    Output {
        ok: status.success(),
        out,
        err,
    }
}
