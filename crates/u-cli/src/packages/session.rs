//! Preflight for commands that execute U. Static commands skip package setup.
use super::files;
use miette::Result;
use std::{path::Path, process::ExitCode};

#[cfg(feature = "python")]
use {
    super::python,
    miette::{IntoDiagnostic, bail},
    std::{env, ffi::OsString, process::Command},
    u_project::package::Manifest,
};

#[derive(clap::Args, Default)]
pub(crate) struct Session {
    /// Add a Python requirement to this invocation only. Repeat for multiple packages.
    #[cfg(feature = "python")]
    #[arg(long, value_name = "REQUIREMENT", conflicts_with_all = ["python_env", "no_sync"])]
    with: Vec<String>,
    /// Skip automatic project dependency setup.
    #[arg(long, conflicts_with_all = ["sync", "locked", "frozen"])]
    no_sync: bool,
    /// Sync project dependencies before execution, allowing downloads unless offline.
    #[arg(long)]
    sync: bool,
    /// Require current lockfiles and leave them unchanged.
    #[arg(long, conflicts_with = "frozen")]
    locked: bool,
    /// Use existing lockfiles without updating them.
    #[arg(long)]
    frozen: bool,
    /// Resolve packages from the local cache only.
    #[arg(long)]
    offline: bool,
}

impl Session {
    /// Returning a status means the child already ran, or setup failed.
    /// Call this before reading stdin so an isolated run inherits it intact.
    pub(crate) fn prepare(&self, start: &Path, _explicit: bool) -> Result<Option<ExitCode>> {
        #[cfg(feature = "python")]
        if env::var_os("ULANG_EPHEMERAL").is_some_and(|s| s == "1") {
            if !self.with.is_empty() {
                bail!("cannot nest --with inside another isolated U environment");
            }
            return Ok(None);
        }
        if self.no_sync {
            return Ok(None);
        }
        let project = match files::discover(start)? {
            Some(root) => match files::manifest(&root) {
                Ok((_, manifest)) => Some((root, manifest)),
                Err(_)
                    if files::read(&root.join("u.toml"))?
                        .is_some_and(|s| u_project::package::virtual_workspace(&s).is_some()) =>
                {
                    None
                }
                Err(error) => return Err(error),
            },
            None => None,
        };
        if let Some((root, manifest)) = &project {
            if self.sync
                || self.locked
                || self.frozen
                || !manifest.dependencies.is_empty()
                || !manifest.dev_dependencies.is_empty()
            {
                super::ensure_native(
                    root,
                    manifest,
                    self.locked,
                    self.frozen,
                    self.offline || !self.sync,
                )?;
            }
            #[cfg(feature = "python")]
            if !_explicit
                && env::var_os("ULANG_PYTHON_ENV").is_none_or(|v| v.is_empty())
                && (self.with.is_empty() || self.sync)
                && self.should_sync(root, manifest)?
            {
                let mut args = self.python_options(Some(manifest));
                if self.offline || !self.sync {
                    args.push("--offline".into());
                }
                let status = python::project(root, manifest, "ensure", &args)?;
                if status != ExitCode::SUCCESS {
                    return Ok(Some(status));
                }
            }
        }
        #[cfg(feature = "python")]
        if !self.with.is_empty() {
            let mut child = Command::new(env::current_exe().into_diagnostic()?);
            child.args(child_args(env::args_os().skip(1)));
            return python::with_packages(
                project.as_ref().map(|p| p.0.as_path()),
                &self.with,
                &child,
                self.offline,
                &self.python_options(project.as_ref().map(|p| &p.1)),
            )
            .map(Some);
        }
        Ok(None)
    }

    #[cfg(feature = "python")]
    fn should_sync(&self, root: &Path, manifest: &Manifest) -> Result<bool> {
        if !self.sync && manifest.python.auto_sync == Some(false) {
            return Ok(false);
        }
        let Some(project) = files::read(&root.join("pyproject.toml"))? else {
            if manifest.python.auto_sync == Some(true) {
                bail!("Python auto-sync requires pyproject.toml. Run ulang add <package> first.");
            }
            return Ok(false);
        };
        let enabled = self.sync
            || manifest
                .python
                .auto_sync
                .unwrap_or_else(|| managed(&project));
        Ok(enabled
            && (self.sync
                || self.locked
                || self.frozen
                || !python::current(root, manifest, &project)?))
    }

    #[cfg(feature = "python")]
    fn python_options(&self, manifest: Option<&Manifest>) -> Vec<OsString> {
        let mut args = Vec::new();
        if self.locked {
            args.push("--locked".into());
        }
        if self.frozen {
            args.push("--frozen".into());
        }
        if let Some(m) = manifest {
            python::apply_selection(m, &mut args);
        }
        args
    }
}

#[cfg(feature = "python")]
fn managed(text: &str) -> bool {
    let Ok(value) = text.parse::<toml::Value>() else {
        return false;
    };
    value
        .get("tool")
        .and_then(|tool| tool.get("ulang"))
        .and_then(|u| u.get("managed"))
        .and_then(toml::Value::as_bool)
        == Some(true)
}

/// Remove only flags consumed by the outer CLI. In particular, inline U
/// source can begin with '-', and everything after '--' belongs to the script.
#[cfg(feature = "python")]
fn child_args(args: impl Iterator<Item = OsString>) -> Vec<OsString> {
    let mut args = args;
    let mut result = Vec::new();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") => {
                result.push(arg);
                result.extend(args);
                break;
            }
            Some("-c" | "--code" | "--stdin-filename" | "--engine" | "--python-env") => {
                result.push(arg);
                result.extend(args.next());
            }
            Some("--with") => {
                args.next();
            }
            Some(arg) if arg.starts_with("--with=") => {}
            Some("--locked" | "--frozen" | "--sync" | "--offline" | "--no-sync") => {}
            _ => result.push(arg),
        }
    }
    result
}

#[cfg(all(test, feature = "python"))]
mod tests {
    use super::*;

    #[test]
    fn child_preserves_inline_code_and_script_arguments() {
        let args = [
            "run",
            "--with",
            "numpy",
            "--offline",
            "--with=torch",
            "--locked",
            "-c",
            "--with",
            "--",
            "--with",
            "actual",
            "--offline",
        ];
        assert_eq!(
            child_args(args.into_iter().map(OsString::from)),
            ["run", "-c", "--with", "--", "--with", "actual", "--offline"]
        );
    }

    #[test]
    fn auto_sync_needs_an_explicit_boolean_opt_in() {
        assert!(managed("[tool.ulang]\nmanaged = true"));
        assert!(!managed("[tool.ulang]\nmanaged = false"));
        assert!(!managed("[tool.ulang]\nmanaged = 'true'"));
        assert!(!managed("[project]\nname = 'existing'"));
    }
}
