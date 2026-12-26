//! Shared filesystem semantics for the CLI and the language server.
//! Analysis never imports Python, loads native libraries or evaluates U code.
mod cache;
pub use cache::AnalysisCache;
mod format;
mod graph;
mod manifest;
pub mod package;
pub mod python_export;
pub mod python_inspect;
mod spacing;
pub use format::{format_source, source_files, write_edits};
pub use graph::{analyze, analyze_many, resolve_module};
pub use manifest::{Project, project_from, valid_name};

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    ops::Range,
    path::{Path, PathBuf},
};
use u_syntax::Program;

pub type Overlays = HashMap<PathBuf, String>;
pub type ModulePaths = HashMap<(PathBuf, Vec<String>), PathBuf>;
/// Ordered, distinct names of checked foreign wildcard imports.
pub type WildcardExports = HashMap<(PathBuf, Vec<String>), Vec<String>>;
pub type ExpressionTypes = HashMap<PathBuf, Vec<(Range<usize>, u_types::Type)>>;

#[derive(Default)]
pub struct Analysis {
    pub sources: HashMap<PathBuf, String>,
    pub paths: ModulePaths,
    pub interfaces: ModulePaths,
    pub wildcard_exports: WildcardExports,
    pub programs: HashMap<PathBuf, Program>,
    pub interface_programs: HashMap<PathBuf, u_syntax::InterfaceProgram>,
    pub parse_failures: HashSet<PathBuf>,
    pub problems: Vec<Problem>,
    pub expr_types: ExpressionTypes,
    /// Sparse migration suggestions resolved by the checker.
    pub preferred_names: HashMap<PathBuf, HashMap<Range<usize>, &'static str>>,
    /// Sparse signatures for tooling. Runtime coercion uses `expr_types`
    /// so reading a stored callback never changes its calling convention.
    pub callable_types: ExpressionTypes,
    pub argument_types: ExpressionTypes,
    pub call_contracts: HashMap<PathBuf, HashMap<Range<usize>, u_types::CallContract>>,
}
impl Analysis {
    /// Report every declaration that a Python-owned interpreter would
    /// reject before initialization, including those in imported modules.
    pub fn check_python_host(&mut self) {
        // No native loader is installed in a Python host. Reject even a nested
        // declaration before any top-level initialization can produce effects.
        for (path, program) in &self.programs {
            for statement in u_syntax::statements(program) {
                if let u_syntax::Stmt::ExternC { span, .. } = statement {
                    self.problems.push(Problem {
                        path: path.clone(),
                        span: span.clone(),
                        message: "extern C is unavailable in the Python extension".into(),
                    });
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Problem {
    pub path: PathBuf,
    pub span: Range<usize>,
    pub message: String,
}

impl Problem {
    fn at(path: &Path, message: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            span: 0..0,
            message: message.into(),
        }
    }
}
impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}
impl std::error::Error for Problem {}

pub fn canonical(path: &Path) -> PathBuf {
    if let Ok(p) = path.canonicalize() {
        return p;
    }
    // Unsaved buffers have no directory entry yet. Resolve the parent where possible.
    if let Some(parent) = path.parent().and_then(|dir| dir.canonicalize().ok())
        && let Some(name) = path.file_name()
    {
        return parent.join(name);
    }
    std::path::absolute(path).unwrap_or_else(|_| path.into())
}

fn read(path: &Path, overlays: &Overlays) -> Result<String, Problem> {
    if let Some(text) = overlays.get(path) {
        return Ok(text.clone());
    }
    fs::read_to_string(path)
        .map_err(|e| Problem::at(path, format!("could not read {}: {e}", path.display())))
}

/// CLI tasks launched by the editor limit automatic discovery to their
/// workspace folder. A regular shell keeps the historical ancestor and
/// working-directory search. Explicit environments win in either case.
pub fn python_environment(start: &Path) -> Option<PathBuf> {
    let root = env::var_os("ULANG_WORKSPACE_ROOT")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    discover_environment(start, root.as_deref())
}

fn discover_environment(start: &Path, root: Option<&Path>) -> Option<PathBuf> {
    let inherited = env::var_os("VIRTUAL_ENV")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    if env::var_os("ULANG_EPHEMERAL").is_some_and(|v| v == "1") && inherited.is_some() {
        return inherited;
    }
    if let Some(explicit) = env::var_os("ULANG_PYTHON_ENV").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    let dir = if start.is_dir() {
        start
    } else {
        start.parent().unwrap_or(start)
    };
    let nearest = if let Some(root) = root {
        let root = root.canonicalize().ok()?;
        let dir = dir.canonicalize().ok()?;
        // The binary in a normal venv can link to a base interpreter.
        // Check the environment directory and its marker instead.
        dir.ancestors()
            .take_while(|p| p.starts_with(&root))
            .map(|p| p.join(".venv"))
            .find(|env| {
                let marker = env.join("pyvenv.cfg");
                marker.is_file()
                    && env.canonicalize().is_ok_and(|p| p.starts_with(&root))
                    && marker.canonicalize().is_ok_and(|p| p.starts_with(&root))
            })
    } else {
        dir.ancestors()
            .map(|p| p.join(".venv"))
            .find(|dir| dir.join("pyvenv.cfg").is_file())
            .or_else(|| {
                env::current_dir()
                    .ok()
                    .map(|dir| dir.join(".venv"))
                    .filter(|dir| dir.join("pyvenv.cfg").is_file())
            })
    };
    // A shell or VS Code can itself have been launched in an unrelated
    // environment. Prefer this project's synchronized packages in that case.
    if nearest.as_ref().is_some_and(|venv| {
        venv.parent().is_some_and(|p| {
            p.join("u.toml").is_file()
                && (p.join("pyproject.toml").is_file() || venv.join(".ulang-managed").is_file())
        })
    }) {
        return nearest;
    }
    inherited.or(nearest)
}

pub fn python_interpreter(start: &Path) -> PathBuf {
    interpreter_for(python_environment(start))
}

/// The server serves multiple workspace folders in one process. Never use
/// its own working directory as an implicit environment for another folder.
pub fn workspace_python_interpreter(start: &Path, root: &Path) -> PathBuf {
    interpreter_for(discover_environment(start, Some(root)))
}

fn interpreter_for(environment: Option<PathBuf>) -> PathBuf {
    environment
        .map(|dir| environment_interpreter(&dir))
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "python".into()
            } else {
                "python3".into()
            }
        })
}

pub fn environment_interpreter(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    })
}
