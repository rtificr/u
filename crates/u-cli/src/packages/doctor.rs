//! Read-only diagnostics. Never activate an environment, import a Python
//! module, run an interpreter, acquire a project lock or update dependencies.
use super::{cache, files, python, verify_native};
use crate::output;
use miette::Result;
use serde::Serialize;
use serde_json::json;
use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(clap::Args)]
pub(crate) struct Options {
    /// Emit checks with machine-readable status values.
    #[arg(long)]
    json: bool,
    /// Select a directory or u.toml instead of the nearest project.
    #[arg(long, alias = "manifest-path")]
    project: Option<PathBuf>,
}

#[derive(Serialize)]
struct Check {
    name: &'static str,
    status: &'static str,
    message: String,
}

#[derive(Default)]
struct Report(Vec<Check>);

impl Report {
    fn check(&mut self, name: &'static str, status: &'static str, message: impl Into<String>) {
        self.0.push(Check {
            name,
            status,
            message: message.into(),
        });
    }

    fn print(&self, json: bool) -> Result<ExitCode> {
        let ok = self.0.iter().all(|c| c.status != "error");
        if json {
            output::line(json!({"ok":ok, "checks": self.0}))?;
        } else {
            for c in &self.0 {
                output::line(format_args!("{:<5} {:<14} {}", c.status, c.name, c.message))?;
            }
        }
        Ok(if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }
}

// A path can come from an environment variable. Do not echo misplaced
// registry URLs or credentials, terminal commands or multiline output.
fn display(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.chars().any(char::is_control) || s.contains(":/") || s.contains('@') && s.contains(':') {
        "<redacted>".into()
    } else {
        s.into_owned()
    }
}

fn uv_info(report: &mut Report, root: &Path, required: bool) {
    let uv = |args: &[&str]| {
        let mut cmd = python::executable();
        cmd.env("UV_OFFLINE", "1")
            .env("UV_PYTHON_DOWNLOADS", "never")
            .args(args);
        if args.first() == Some(&"cache") {
            cmd.arg("--project").arg(root);
        }
        let output = cmd.output().ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout).ok()
    };
    let version = uv(&["--version"]).and_then(|text| {
        let mut tokens = text.split_whitespace();
        if tokens.next()? != "uv" {
            return None;
        }
        semver::Version::parse(tokens.next()?).ok()
    });
    if let Some(version) = version {
        report.check("uv", "ok", version.to_string());
        if let Some(path) = uv(&["cache", "dir", "--offline"]) {
            report.check("Python cache", "info", display(Path::new(path.trim_end())));
        } else {
            report.check(
                "Python cache",
                "warn",
                "Check `ulang cache dir` and your uv configuration.",
            );
        }
    } else if required {
        report.check(
            "uv",
            "error",
            "Install uv on PATH or set ULANG_UV to its executable.",
        );
    } else {
        report.check(
            "uv",
            "info",
            "Unavailable. Install uv to manage Python packages.",
        );
    }
}

fn python_files(root: &Path, auto_sync: bool, report: &mut Report) -> (bool, bool) {
    let project = match files::read(&root.join("pyproject.toml")) {
        Ok(None) if auto_sync => {
            report.check("pyproject.toml", "error", "Missing with Python auto-sync enabled. Run `ulang add PACKAGE` or restore pyproject.toml.");
            true
        }
        Ok(None) => false,
        Ok(Some(text)) if text.parse::<toml::Table>().is_ok() => {
            report.check("pyproject.toml", "ok", "Present.");
            true
        }
        _ => {
            report.check(
                "pyproject.toml",
                "error",
                "Check file permissions, links and TOML syntax.",
            );
            true
        }
    };
    let lock = match files::read(&root.join("uv.lock")) {
        Ok(None) if !project => return (false, false),
        Ok(None) => {
            report.check(
                "uv.lock",
                "error",
                "Missing. Run `ulang sync` to lock and install Python packages.",
            );
            return (project, false);
        }
        _ if !project => {
            report.check(
                "uv.lock",
                "error",
                "Restore the pyproject.toml associated with uv.lock.",
            );
            return (true, false);
        }
        result => result
            .ok()
            .flatten()
            .and_then(|text| text.parse::<toml::Table>().ok()),
    };
    let Some(packages) = lock
        .as_ref()
        .and_then(|data| data.get("package"))
        .and_then(toml::Value::as_array)
    else {
        report.check(
            "uv.lock",
            "error",
            "Cannot read the package list. Restore uv.lock and run `ulang lock --check`.",
        );
        return (project, false);
    };
    report.check(
        "uv.lock",
        "ok",
        format!(
            "{} locked package{}. Check freshness with `ulang lock --check`.",
            packages.len(),
            if packages.len() == 1 { "" } else { "s" }
        ),
    );
    let torch = packages
        .iter()
        .any(|p| p.get("name").and_then(toml::Value::as_str) == Some("torch"));
    (project, torch)
}

fn environment(root: &Path, required: bool, torch: bool, report: &mut Report) {
    let version = python::version();
    if cfg!(feature = "python") {
        report.check("CPython", "ok", format!("{version} embedded."));
    } else {
        report.check(
            "CPython",
            if required { "error" } else { "info" },
            "Python execution is disabled. Build u-cli with its default features to use Python.",
        );
    }

    let venv = root.join(".venv");
    let selected = u_project::python_environment(root).map(|p| u_project::canonical(&p));
    if selected.as_ref() == Some(&venv)
        && let Some(inherited) = env::var_os("VIRTUAL_ENV").filter(|s| !s.is_empty())
        && u_project::canonical(Path::new(&inherited)) != venv
    {
        report.check(
            "VIRTUAL_ENV",
            "info",
            "Ignoring an unrelated active environment. Using the project .venv.",
        );
    }
    let compatible = python::check_environment(&venv);
    match compatible {
        Ok(true) => report.check(".venv", "ok", format!("Compatible with CPython {version}.")),
        Ok(false) if required => report.check(".venv", "error", "Missing. Run `ulang sync`."),
        Ok(false) => {}
        Err(_) => report.check(".venv", "error", format!("Cannot use this directory with CPython {version}. Move it aside and run `ulang venv` or `ulang sync`.")),
    }

    let Some(selected) = selected else {
        report.check("Interpreter", "info", "No virtual environment selected.");
        return;
    };
    if selected == venv && !matches!(compatible, Ok(true)) {
        return;
    }
    if selected != venv {
        if required {
            report.check("Selection", "warn", "Execution uses another environment. `ulang sync` targets the project .venv. Review ULANG_PYTHON_ENV and VIRTUAL_ENV.");
        }
        if !matches!(python::check_environment(&selected), Ok(true)) {
            report.check(
                "Interpreter",
                if required { "error" } else { "warn" },
                format!(
                    "Check ULANG_PYTHON_ENV and VIRTUAL_ENV for a CPython {version} environment."
                ),
            );
            return;
        }
    }
    report.check(
        "Interpreter",
        "info",
        display(&u_project::environment_interpreter(&selected)),
    );
    let installed = python::site_packages(&selected).join("torch/__init__.py");
    if installed.is_file() {
        report.check("torch","info","Found in site-packages. For a missing editor import, match this interpreter and run U: Refresh Python Imports.");
    } else if torch {
        report.check("torch","warn","In uv.lock but absent from this site-packages. Check selected groups and extras with `ulang sync`.");
    }
}

pub(crate) fn run(options: Options) -> Result<ExitCode> {
    let mut report = Report::default();
    let Ok(root) = files::root(options.project) else {
        report.check(
            "Project",
            "error",
            "Cannot find a regular u.toml. Choose --project DIRECTORY or run `ulang init`.",
        );
        return report.print(options.json);
    };
    report.check("Project", "info", display(&root));
    let mut auto_sync = false;
    match files::manifest(&root) {
        Ok((_, manifest)) => {
            auto_sync = manifest.python.auto_sync == Some(true);
            report.check("u.toml", "ok", &manifest.package.name);
            if matches!(files::present(&root.join("u.lock")), Ok(false))
                && u_project::project_from(&root).is_ok()
            {
                report.check(
                    "u.lock",
                    "info",
                    "No lock. Run `ulang lock` before using --locked.",
                );
            } else if verify_native(&root, &manifest).is_ok() {
                report.check("u.lock", "ok", "Dependencies verified.");
            } else {
                report.check("u.lock","error","Check the lock and installed U sources with `ulang sync --native --check`. Restore the lock or run `ulang sync --native`.");
            }
        }
        Err(_) => report.check(
            "u.toml",
            "error",
            "Check the manifest with `ulang info`. For a workspace, run `ulang -p NAME doctor`.",
        ),
    }
    if let Ok(path) = cache::location() {
        report.check("U cache", "info", display(&path));
    } else {
        report.check(
            "U cache",
            "warn",
            "Set ULANG_CACHE_DIR to a personal cache directory.",
        );
    }
    let (required, torch) = python_files(&root, auto_sync, &mut report);
    uv_info(&mut report, &root, required);
    environment(&root, required, torch, &mut report);
    report.print(options.json)
}
