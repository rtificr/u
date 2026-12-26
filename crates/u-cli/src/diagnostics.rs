use crate::output;
use miette::{LabeledSpan, NamedSource, Report, Result, miette};
use std::{borrow::Cow, path::Path, process::ExitCode};
use u_project::{Analysis, Problem};

pub fn check(source: crate::Source, json: bool, short: bool, style: bool) -> Result<ExitCode> {
    let location = source.path().to_owned();
    let selection = source.read(true).and_then(|(path, overlays)| {
        let files = if overlays.is_empty() {
            crate::files::select(path, crate::files::Selection::Sources)?.files
        } else {
            path.into_iter().collect()
        };
        if files.is_empty() {
            return Err(miette!("no U sources to check"));
        }
        Ok((files, overlays))
    });
    let graph = match selection {
        Ok((files, overlays)) => {
            let mut graph = u_project::analyze_many(&files, &overlays);
            if style {
                crate::style::check(&mut graph, &files);
            }
            graph
        }
        Err(error) if json || short => {
            // Keep the requested output format even for discovery errors.
            let path = u_project::canonical(&location);
            let problem = path
                .is_dir()
                .then(|| u_project::project_from(&path).err())
                .flatten();
            Analysis {
                problems: vec![problem.unwrap_or_else(|| Problem {
                    path,
                    span: 0..0,
                    message: error.to_string(),
                })],
                ..Default::default()
            }
        }
        Err(error) => return Err(error),
    };
    if json {
        let array = sorted(&graph)
            .into_iter()
            .map(|p| {
                serde_json::json!({
                    "path":p.path.to_string_lossy(),"start":p.span.start,"end":p.span.end,
                    "message":p.message,"severity":"error"
                })
            })
            .collect::<Vec<_>>();
        output::line(serde_json::Value::Array(array))?;
    } else if short {
        compact(&graph)?;
    } else {
        report(&graph)?;
    }
    Ok(if graph.problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn sorted(graph: &Analysis) -> Vec<&Problem> {
    let mut diagnostics = graph.problems.iter().collect::<Vec<_>>();
    diagnostics.sort_by_key(|p| (&p.path, p.span.start, p.span.end, &p.message));
    diagnostics.dedup_by(|a, b| a.path == b.path && a.span == b.span && a.message == b.message);
    diagnostics
}

fn source_text<'a>(graph: &'a Analysis, file: &Path) -> Option<Cow<'a, str>> {
    if let Some(text) = graph.sources.get(file) {
        return Some(Cow::Borrowed(text));
    }
    // A manifest error can precede source loading. Never try to read an
    // arbitrary path from a discovery error (for example a named pipe).
    if file.file_name().is_some_and(|name| name == "u.toml") && file.is_file() {
        return std::fs::read_to_string(file).ok().map(Cow::Owned);
    }
    None
}

/// Emit absolute, clickable locations with one-based VS Code coordinates.
/// Advance through each source once, even on a file with many diagnostics.
fn compact(graph: &Analysis) -> Result<()> {
    let diagnostics = sorted(graph);
    for group in diagnostics.chunk_by(|a, b| a.path == b.path) {
        let path = &group[0].path;
        let text = source_text(graph, path).unwrap_or_default();
        let prefix = format!("{}: ", path.display());
        let location = path.to_string_lossy().replace(['\r', '\n'], " ");
        let (mut offset, mut line, mut column) = (0, 1usize, 1);
        for problem in group {
            let next = text.floor_char_boundary(problem.span.start);
            for c in text[offset..next].chars() {
                if c == '\n' {
                    line += 1;
                    column = 1;
                } else {
                    column += c.len_utf16();
                }
            }
            offset = next;
            let message = problem
                .message
                .strip_prefix(&prefix)
                .unwrap_or(&problem.message);
            output::diagnostic(format_args!(
                "{location}:{line}:{column}: error: {}",
                message.replace(['\r', '\n'], " ")
            ))?;
        }
    }
    Ok(())
}

pub fn diagnostic(problem: &Problem, graph: &Analysis) -> Report {
    let text = source_text(graph, &problem.path).map(Cow::into_owned);
    let Some(text) = text else {
        return miette!("{problem}");
    };
    let span = problem.span.clone();
    if text.get(span.clone()).is_none() {
        return miette!("{problem}");
    }
    let name = problem.path.display().to_string();
    miette!(
        labels = vec![LabeledSpan::underline(span)],
        "{}",
        problem.message
    )
    .with_source_code(NamedSource::new(name, text))
}

pub fn report(graph: &Analysis) -> Result<()> {
    let diagnostics = sorted(graph);
    for problem in &diagnostics {
        output::diagnostic(format_args!("{:?}", diagnostic(problem, graph)))?;
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(miette!("check failed with {} error(s)", diagnostics.len()))
    }
}
