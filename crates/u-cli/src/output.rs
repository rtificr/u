//! Keep stdout failures distinct from file, input and diagnostic errors.
//! An embedding host can handle print errors itself. The CLI treats only an
//! uncaught broken stdout pipe as a quiet early termination.
use miette::{IntoDiagnostic, Report, Result};
use std::{
    fmt,
    io::{self, Write},
    process::ExitCode,
};

#[derive(Debug)]
struct StdoutError(io::Error);

impl fmt::Display for StdoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "writing stdout failed: {}", self.0)
    }
}
impl std::error::Error for StdoutError {}
impl miette::Diagnostic for StdoutError {}

pub fn stdout(result: io::Result<()>) -> Result<()> {
    result.map_err(|e| Report::new(StdoutError(e)))
}

pub fn line(value: impl fmt::Display) -> Result<()> {
    stdout(writeln!(io::stdout().lock(), "{value}"))
}

pub fn text(text: &str) -> Result<()> {
    let mut out = io::stdout().lock();
    stdout(out.write_all(text.as_bytes()).and_then(|()| out.flush()))
}

pub fn diagnostic(message: impl fmt::Display) -> Result<()> {
    writeln!(io::stderr().lock(), "{message}").into_diagnostic()
}

pub fn kind(error: &Report) -> Option<io::ErrorKind> {
    if let Some(error) = error.downcast_ref::<StdoutError>() {
        Some(error.0.kind())
    } else {
        error
            .downcast_ref::<u_runtime::RuntimeError>()?
            .stdout_error
    }
}

pub fn status(result: Result<ExitCode>) -> ExitCode {
    let error = match result {
        Ok(status) => return status,
        Err(error) => error,
    };
    match kind(&error) {
        Some(io::ErrorKind::BrokenPipe) if cfg!(unix) => return ExitCode::from(141),
        Some(io::ErrorKind::BrokenPipe) => return ExitCode::FAILURE,
        Some(_) => {
            let _ = writeln!(io::stderr().lock(), "Error: {error}");
        }
        None => {
            let _ = writeln!(io::stderr().lock(), "Error: {error:?}");
        }
    }
    ExitCode::FAILURE
}
