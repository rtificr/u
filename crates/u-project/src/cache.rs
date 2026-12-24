//! Keep syntax only. Name lookup must see newly created files, manifest edits,
//! unsaved dependencies and changes to the public surface of imported modules.
use crate::Problem;
use indexmap::IndexMap;
use std::path::{Path, PathBuf};
use u_syntax::{InterfaceProgram, ParseError, Program};

/// A bounded per-workspace parse cache. Reuse requires identical source text
/// at the same canonical path, including for negative results.
#[derive(Default)]
pub struct AnalysisCache {
    pub(crate) sources: Cache<Program>,
    pub(crate) interfaces: Cache<Option<InterfaceProgram>>,
}
impl AnalysisCache {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// Number of file snapshots reused since creation or the last clear.
    pub fn hits(&self) -> usize {
        self.sources.hits + self.interfaces.hits
    }
}

#[derive(Clone)]
pub(crate) struct Parsed<T> {
    pub value: T,
    pub problems: Vec<Problem>,
    pub failed: bool,
}
#[derive(Default)]
pub(crate) struct Cache<T> {
    entries: IndexMap<PathBuf, (String, Parsed<T>)>,
    bytes: usize,
    hits: usize,
}
impl<T: Clone> Cache<T> {
    pub fn parse(
        cache: Option<&mut Self>,
        path: &Path,
        text: &str,
        parser: fn(&Path, &str) -> Parsed<T>,
    ) -> Parsed<T> {
        let Some(cache) = cache else {
            return parser(path, text);
        };
        if let Some((source, result)) = cache.entries.get(path)
            && source == text
        {
            cache.hits += 1;
            return result.clone();
        }
        let result = parser(path, text);
        if let Some((source, _)) = cache.entries.shift_remove(path) {
            cache.bytes -= source.len()
        }
        const LIMIT: usize = 2 * 1024 * 1024;
        if text.len() <= LIMIT {
            while cache.bytes + text.len() > LIMIT || cache.entries.len() >= 256 {
                if let Some((_, (old, _))) = cache.entries.shift_remove_index(0) {
                    cache.bytes -= old.len()
                } else {
                    break;
                }
            }
            cache
                .entries
                .insert(path.to_owned(), (text.to_owned(), result.clone()));
            cache.bytes += text.len();
        }
        result
    }
}

fn parse_error(path: &Path, error: ParseError) -> Problem {
    let offset = error.span.offset();
    Problem {
        path: path.to_owned(),
        span: offset..offset + error.span.len(),
        message: error.message,
    }
}

pub(crate) fn parse_program(path: &Path, text: &str) -> Parsed<Program> {
    let (value, errors) = u_syntax::parse_recovering(path.display().to_string(), text);
    Parsed {
        value,
        failed: !errors.is_empty(),
        problems: errors.into_iter().map(|e| parse_error(path, e)).collect(),
    }
}

pub(crate) fn parse_interface(path: &Path, text: &str) -> Parsed<Option<InterfaceProgram>> {
    let name = path.display().to_string();
    let interface = match u_syntax::parse_interface(name.clone(), text) {
        Ok(interface) => interface,
        Err(error) => {
            return Parsed {
                value: None,
                failed: true,
                problems: vec![parse_error(path, error)],
            };
        }
    };
    let mut problems = Vec::new();
    if !path
        .with_extension("")
        .ends_with(interface.module.iter().collect::<PathBuf>())
    {
        problems.push(Problem {
            path: path.to_owned(),
            span: interface.module_span.clone(),
            message: format!(
                "interface declares module {} but does not match its file path",
                interface.module.join(".")
            ),
        });
    }
    if let Err(error) = u_types::check_interface(&interface, name, text.to_owned()) {
        let offset = error.span.offset();
        problems.push(Problem {
            path: path.to_owned(),
            span: offset..offset + error.span.len(),
            message: error.message,
        });
    }
    Parsed {
        value: Some(interface),
        problems,
        failed: false,
    }
}
