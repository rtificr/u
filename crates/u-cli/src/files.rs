use crate::output;
use miette::{IntoDiagnostic, Result, miette};
use std::{
    env, fs,
    path::{Path, PathBuf},
};
use u_project::{Project, format_source, project_from, source_files, valid_name, write_edits};

pub fn project(start: &Path) -> Result<Project> {
    project_from(start).into_diagnostic()?.ok_or_else(|| {
        miette!(
            help = "Supply a .u path or create a project with `ulang new my-app`.",
            "no u.toml found from {}",
            start.display()
        )
    })
}

#[derive(Clone, Copy, PartialEq)]
pub enum Selection {
    Sources,
    Tests,
}

pub struct SelectedFiles {
    pub files: Vec<PathBuf>,
    /// Set only when the caller requested the entire project.
    pub project_root: Option<PathBuf>,
}

/// Project discovery never follows links to files or directories. A supplied
/// file is a selection in its own right, including standalone script tests.
pub fn select(path: Option<PathBuf>, kind: Selection) -> Result<SelectedFiles> {
    let interfaces = kind == Selection::Sources;
    let root = if let Some(path) = path {
        let path = std::path::absolute(&path).into_diagnostic()?;
        let meta = fs::symlink_metadata(&path).map_err(|e| miette!("{}: {e}", path.display()))?;
        if meta.is_symlink() {
            return Err(miette!("refusing to traverse symlink {}", path.display()));
        }
        if meta.is_file() {
            if !path
                .extension()
                .is_some_and(|e| e == "u" || interfaces && e == "ui")
            {
                return Err(miette!(
                    "expected a U source file, found {}",
                    path.display()
                ));
            }
            return Ok(SelectedFiles {
                files: vec![path],
                project_root: None,
            });
        }
        if !meta.is_dir() {
            return Err(miette!("expected an ordinary file or directory"));
        }
        // An explicit project root has the same selection as no path.
        if !path.join("u.toml").is_file() {
            return Ok(SelectedFiles {
                files: source_files(&path, interfaces).into_diagnostic()?,
                project_root: None,
            });
        }
        project(&path)?.root
    } else {
        project(&env::current_dir().into_diagnostic()?)?.root
    };
    let mut files = Vec::new();
    if interfaces {
        files.extend(source_files(&root.join("src"), true).into_diagnostic()?);
    }
    files.extend(source_files(&root.join("tests"), interfaces).into_diagnostic()?);
    files.sort();
    files.dedup();
    Ok(SelectedFiles {
        files,
        project_root: Some(root),
    })
}

pub fn format(file: Option<PathBuf>, check: bool) -> Result<()> {
    if file.as_deref() == Some(Path::new("-")) {
        let source = crate::source::stdin()?;
        let formatted = format_source(&source, "    ").map_err(|e| miette!("<stdin>: {e}"))?;
        if check {
            if formatted != source {
                return Err(miette!(
                    help = "Pipe the same source through `ulang fmt -` to format it.",
                    "would format <stdin>"
                ));
            }
        } else {
            output::text(&formatted)?;
        }
        return Ok(());
    }
    let files = select(file, Selection::Sources)?.files;
    if files.is_empty() {
        return Err(miette!("no U source files found to format"));
    }
    let mut edits = Vec::new();
    for path in files {
        let source = fs::read_to_string(&path).map_err(|e| miette!("{}: {e}", path.display()))?;
        let formatted =
            format_source(&source, "    ").map_err(|e| miette!("{}: {e}", path.display()))?;
        if formatted != source {
            edits.push((path, source, formatted));
        }
    }
    if edits.is_empty() {
        return Ok(());
    }
    if check {
        for (file, _, _) in &edits {
            output::diagnostic(format_args!("would format {}", file.display()))?;
        }
        return Err(miette!("{} file(s) require formatting", edits.len()));
    }
    write_edits(&edits).into_diagnostic()?;
    for (file, _, _) in edits {
        output::diagnostic(format_args!("formatted {}", file.display()))?;
    }
    Ok(())
}

pub fn new_project(name: &str) -> Result<()> {
    if !valid_name(name) {
        return Err(miette!(
            "project names start with a lowercase letter and use lowercase letters, digits, hyphens or underscores"
        ));
    }
    let root = env::current_dir().into_diagnostic()?.join(name);
    fs::create_dir(&root).map_err(|e| miette!("cannot create {}: {e}", root.display()))?;
    fs::create_dir(root.join("src")).into_diagnostic()?;
    fs::create_dir(root.join("tests")).into_diagnostic()?;
    fs::write(
        root.join("u.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[dependencies]\n"),
    )
    .into_diagnostic()?;
    fs::write(
        root.join("src/main.u"),
        "# Your U program starts here.\nprint(\"Hello from U!\")\n",
    )
    .into_diagnostic()?;
    fs::write(root.join("tests/main.u"), "assert(true)\n").into_diagnostic()?;
    output::diagnostic(format_args!(
        "created {}\n\n  cd {name}\n  ulang run\n  ulang test",
        root.display()
    ))?;
    Ok(())
}
