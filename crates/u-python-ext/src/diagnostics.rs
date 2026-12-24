//! U spans are byte offsets. Python traceback columns count Unicode code points.
use pyo3::{
    create_exception,
    exceptions::{PyRuntimeError, PySyntaxError},
    prelude::*,
};
use u_project::Problem;
use u_runtime::RuntimeError as EvaluationError;

create_exception!(
    ulang,
    CompileError,
    PySyntaxError,
    "A U source, resolution or type error."
);
create_exception!(
    ulang,
    RuntimeError,
    PyRuntimeError,
    "A U evaluation or module lifetime error."
);

fn position(source: &str, byte: usize) -> (usize, usize) {
    let prefix = &source[..source.floor_char_boundary(byte)];
    let line = prefix.bytes().filter(|&c| c == b'\n').count() + 1;
    let start = prefix.rfind('\n').map_or(0, |i| i + 1);
    (line, prefix[start..].chars().count() + 1)
}

fn line_at(source: &str, line: usize) -> String {
    source
        .split('\n')
        .nth(line - 1)
        .unwrap_or_default()
        .trim_end_matches('\r')
        .into()
}

pub(crate) fn compile(problem: &Problem, source: &str) -> PyErr {
    let filename = problem.path.display().to_string();
    let (line, column) = position(source, problem.span.start);
    let (end_line, end_column) = position(source, problem.span.end);
    CompileError::new_err((
        problem.message.clone(),
        (
            filename,
            line,
            column,
            line_at(source, line),
            end_line,
            end_column,
        ),
    ))
}

pub(crate) fn runtime(error: EvaluationError) -> PyErr {
    let file = error.src.name();
    let text = error.src.inner();
    let (line, column) = position(text, error.span.offset());
    let mut message = format!("{} ({file}:{line}:{column})", error.message);
    for site in &error.trace {
        let (line, column) = position(site.src.inner(), site.span.offset());
        message.push_str(&format!(
            "\n  {} ({}:{line}:{column})",
            site.description,
            site.src.name()
        ));
    }
    let exception = RuntimeError::new_err(message);
    Python::attach(|py| {
        let instance = exception.value(py);
        let _ = instance.setattr("filename", file);
        let _ = instance.setattr("lineno", line);
        let _ = instance.setattr("offset", column);
        let _ = instance.setattr("text", line_at(text, line));
    });
    exception
}

pub(crate) fn callback(message: String) -> PyErr {
    // U callbacks supply their source location in the final (path:line)
    // suffix. Preserve the diagnostic even for errors without a location.
    let location = message
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once(" ("))
        .and_then(|(_, suffix)| suffix.rsplit_once(':'))
        .and_then(|(path, line)| Some((path.to_owned(), line.parse::<usize>().ok()?)));
    let exception = RuntimeError::new_err(message);
    if let Some((filename, line)) = location {
        Python::attach(|py| {
            let instance = exception.value(py);
            let _ = instance.setattr("filename", filename);
            let _ = instance.setattr("lineno", line);
        });
    }
    exception
}

#[cfg(test)]
mod tests {
    use super::position;

    #[test]
    fn python_columns_count_unicode_scalars_and_handle_the_end_of_input() {
        let source = "π\n🍏 = 2";
        assert_eq!(position(source, "π\n🍏 ".len()), (2, 3));
        assert_eq!(position(source, source.len()), (2, 6));
        assert_eq!(position("", 0), (1, 1));
    }
}
