//! The Python package manager is uv. It owns resolution, lockfiles, wheels,
//! indexes and installation. Keep project selection and U's ABI policy here.
mod selection;
mod spec;
#[cfg(test)]
mod tests;
mod torch;

use crate::output::diagnostic;
use miette::{IntoDiagnostic, Result, WrapErr, bail, miette};
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, ExitStatus},
    time::SystemTime,
};
use u_project::package::Manifest;

pub(super) fn version() -> String {
    #[cfg(feature = "python")]
    {
        u_python::linked_version()
    }
    #[cfg(not(feature = "python"))]
    {
        "3.13".to_owned()
    }
}

fn template(name: &str) -> Result<String> {
    if !u_project::valid_name(name) {
        bail!("invalid U project name {name:?}");
    }
    Ok(format!(
        r#"[project]
name = "u-{name}-env"
version = "0.1.0"
requires-python = ">=3.13,<3.15"
dependencies = []

[tool.uv]
package = false

[tool.ulang]
managed = true
"#
    ))
}

/// Also reject dangling links. Neither initialization nor uv may redirect an
/// update into another project through one of these paths.
fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => {
            bail!("refusing to manage a symlink at {}", path.display());
        }
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e)
            .into_diagnostic()
            .wrap_err_with(|| format!("reading {}", path.display())),
    }
}

pub(super) fn init(root: &Path, name: &str) -> Result<bool> {
    let path = root.join("pyproject.toml");
    if exists(&path)? {
        if !path.is_file() {
            bail!("{} must be a regular file", path.display());
        }
        return Ok(false);
    }
    if exists(&root.join("uv.lock"))? {
        bail!("uv.lock already exists. Restore the matching pyproject.toml first.");
    }
    let mut temporary = tempfile::NamedTempFile::new_in(root).into_diagnostic()?;
    temporary
        .write_all(template(name)?.as_bytes())
        .into_diagnostic()?;
    temporary
        .persist_noclobber(&path)
        .into_diagnostic()
        .wrap_err_with(|| format!("creating {}", path.display()))?;
    Ok(true)
}

pub(super) fn executable() -> Command {
    Command::new(env::var_os("ULANG_UV").unwrap_or_else(|| "uv".into()))
}

fn start_error(err: io::Error) -> miette::Report {
    miette!(
        "cannot start uv ({err}). Install uv from https://docs.astral.sh/uv/getting-started/installation/ and ensure it is on PATH, or set ULANG_UV to its executable."
    )
}

fn exit(status: ExitStatus) -> ExitCode {
    status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

fn run(command: &mut Command) -> Result<ExitCode> {
    command.status().map(exit).map_err(start_error)
}

/// Explicit passthrough retains uv's own environment and target selection.
pub(super) fn uv(action: &str, args: &[OsString]) -> Result<ExitCode> {
    let mut command = executable();
    if !action.is_empty() && action != "uv" {
        command.arg(action);
    }
    run(command.args(args))
}

fn scoped() -> Command {
    let mut command = executable();
    for key in [
        "UV_PROJECT",
        "UV_WORKING_DIR",
        "UV_PROJECT_ENVIRONMENT",
        "UV_SYSTEM_PYTHON",
        "UV_VENV_CLEAR",
        "UV_NO_PROJECT",
        "VIRTUAL_ENV",
        "CONDA_PREFIX",
    ] {
        command.env_remove(key);
    }
    command.env("UV_PYTHON", format!("cpython@{}", version()));
    command
}

/// --project preserves the caller's working directory for paths such as -r,
/// local wheels, and export output. A nested uv workspace may select a parent
/// lockfile even with --project, so check that case with uv itself.
fn select(command: &mut Command, root: &Path) -> Result<()> {
    exists(&root.join("uv.lock"))?;
    if root
        .ancestors()
        .skip(1)
        .any(|p| p.join("pyproject.toml").is_file())
    {
        let output = scoped()
            .args(["workspace", "dir", "--offline", "--project"])
            .arg(root)
            .output()
            .map_err(start_error)?;
        if !output.status.success() {
            bail!(
                "uv could not identify this workspace. {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let workspace = String::from_utf8(output.stdout).into_diagnostic()?;
        if Path::new(workspace.trim_end())
            .canonicalize()
            .into_diagnostic()?
            != root
        {
            bail!(
                "this project belongs to the uv workspace at {}. Use ulang uv there to manage its shared lockfile.",
                workspace.trim_end()
            );
        }
    }
    command
        .arg("--project")
        .arg(root)
        .env("UV_PROJECT_ENVIRONMENT", root.join(".venv"));
    Ok(())
}

fn validate_args(action: &str, args: &[OsString]) -> Result<Vec<OsString>> {
    let mut iter = args.iter();
    let mut validated = Vec::with_capacity(args.len());
    while let Some(original) = iter.next() {
        if original == "--" {
            validated.push(original.clone());
            validated.extend(iter.cloned());
            break;
        }
        let arg = original.to_string_lossy();
        let (option, value) = arg
            .split_once('=')
            .map_or((arg.as_ref(), None), |(k, v)| (k, Some(v)));
        if matches!(
            option,
            "--directory"
                | "--project"
                | "--active"
                | "--script"
                | "--system"
                | "--no-project"
                | "--all-packages"
        ) || option == "--package" && action != "tree"
        {
            bail!("{option} can change the target project. Use ulang uv for direct uv options.");
        }
        let requested = if matches!(option, "--python" | "-p") {
            Some(value.or_else(|| iter.next()?.to_str()).unwrap_or_default())
        } else {
            option.strip_prefix("-p")
        };
        if let Some(requested) = requested {
            let expected = version();
            if requested != expected && requested != format!("cpython@{expected}") {
                bail!("U requires CPython {expected}. Use ulang uv to manage another interpreter.");
            }
            // scoped() already chose CPython. Environment queries additionally
            // supply the exact .venv executable, so do not pass --python twice.
        } else {
            validated.push(original.clone());
        }
    }
    Ok(validated)
}

pub(super) fn site_packages(venv: &Path) -> PathBuf {
    if cfg!(windows) {
        venv.join("Lib/site-packages")
    } else {
        venv.join(format!("lib/python{}/site-packages", version()))
    }
}

pub(super) fn check_environment(venv: &Path) -> Result<bool> {
    if !exists(venv)? {
        return Ok(false);
    }
    let cfg = venv.join("pyvenv.cfg");
    // The executable normally links to the base interpreter. The marker
    // itself must belong to this environment, just like its site-packages.
    if !exists(&cfg)? || !cfg.is_file() {
        bail!(
            "refusing to replace {} without a regular pyvenv.cfg",
            venv.display()
        );
    }
    let cfg = fs::read_to_string(cfg)
        .into_diagnostic()
        .wrap_err_with(|| {
            format!(
                "refusing to replace {} without a readable pyvenv.cfg",
                venv.display()
            )
        })?;
    let setting = |key: &str| {
        cfg.lines()
            .filter_map(|s| s.split_once('='))
            .find_map(|(k, v)| (k.trim() == key).then_some(v.trim()))
    };
    let expected = version();
    let interpreter = u_project::environment_interpreter(venv);
    let site = site_packages(venv);
    if !interpreter.is_file()
        || !site.is_dir()
        || !site.canonicalize().into_diagnostic()?.starts_with(venv)
        || !interpreter
            .parent()
            .unwrap()
            .canonicalize()
            .into_diagnostic()?
            .starts_with(venv)
        || setting("implementation").is_some_and(|s| !s.eq_ignore_ascii_case("cpython"))
        || setting("version")
            .or_else(|| setting("version_info"))
            .is_none_or(|v| v.split('.').take(2).collect::<Vec<_>>().join(".") != expected)
    {
        bail!(
            "{} is incompatible with CPython {expected}. Move it aside before creating a matching environment.",
            venv.display()
        );
    }
    Ok(true)
}

const OWNER: &str = "Created by ulang\n";
fn owned(venv: &Path) -> Result<bool> {
    let path = venv.join(".ulang-managed");
    Ok(exists(&path)? && fs::read_to_string(path).into_diagnostic()? == OWNER)
}

fn record_creation(venv: &Path) -> Result<()> {
    File::create_new(venv.join(".ulang-managed"))
        .into_diagnostic()?
        .write_all(OWNER.as_bytes())
        .into_diagnostic()
}

fn record_sync(venv: &Path, created: bool) -> Result<()> {
    if created {
        record_creation(venv)?;
    }
    // Give editor watchers a single event even when the lockfile didn't change.
    touch(&venv.join(".ulang-updated"))
}

fn touch(stamp: &Path) -> Result<()> {
    let file = if exists(stamp)? {
        File::options().write(true).open(stamp)
    } else {
        File::create_new(stamp)
    }
    .into_diagnostic()?;
    file.set_modified(SystemTime::now()).into_diagnostic()
}

// Filesystem timestamps can lag the clock used for the sync marker. Record
// the actual selection and Python requirements too, including edits that
// preserve timestamps. Keep credentials from pyproject.toml out of the marker.
fn sync_key(manifest: &Manifest, project: &str) -> Result<String> {
    use sha2::{Digest, Sha256};
    let python = &manifest.python;
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(&(&python.groups, &python.extras)).into_diagnostic()?);
    hash.update(project.as_bytes());
    Ok(format!("{:x}\n", hash.finalize()))
}

fn record_ensure(venv: &Path, key: &str) -> Result<()> {
    let stamp = venv.join(".ulang-ensured");
    let previous = super::files::read(&stamp)?;
    super::files::write(&stamp, previous.as_deref(), key, true)?;
    touch(&stamp)
}

/// Only reuse a completed implicit sync of a U-owned environment. A separate
/// marker matters: an explicit sync can select different groups or extras.
#[cfg(feature = "python")]
pub(super) fn current(root: &Path, manifest: &Manifest, project: &str) -> Result<bool> {
    let venv = root.join(".venv");
    if !check_environment(&venv)? || !owned(&venv)? {
        return Ok(false);
    }
    let stamp = venv.join(".ulang-ensured");
    if super::files::read(&stamp)? != Some(sync_key(manifest, project)?) {
        return Ok(false);
    }
    let modified = |path: &Path| path.metadata().and_then(|m| m.modified()).ok();
    let Some(checked) = modified(&stamp) else {
        return Ok(false);
    };
    for path in [
        root.join("u.toml"),
        root.join("pyproject.toml"),
        root.join("uv.lock"),
        venv.join("pyvenv.cfg"),
        venv.join(".ulang-updated"),
        site_packages(&venv),
    ] {
        if !exists(&path)? || modified(&path).is_none_or(|time| time >= checked) {
            return Ok(false);
        }
    }
    for name in ["uv.toml", ".python-version"] {
        if modified(&root.join(name)).is_some_and(|time| time >= checked) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn launch(command: &mut Command, venv: &Path, existed: bool, syncing: bool) -> Result<ExitCode> {
    let result = run(command)?;
    if syncing && check_environment(venv)? {
        // uv can create the project venv before discovering an unsatisfiable
        // requirement. A failed first add must not make that new environment
        // look user-owned forever. Never claim a pre-existing environment.
        let recorded = if result == ExitCode::SUCCESS {
            record_sync(venv, !existed)
        } else if !existed {
            record_creation(venv)
        } else {
            Ok(())
        };
        if let Err(err) = recorded {
            diagnostic(format!(
                "warning: could not record environment update ({err})"
            ))?;
        }
    }
    Ok(result)
}

fn has(args: &[OsString], flag: &str) -> bool {
    args.iter().take_while(|a| *a != "--").any(|a| a == flag)
}

/// Apply project defaults per category. For example, --extra plots replaces
/// the configured extras while retaining any selected dependency groups.
pub(super) fn apply_selection(manifest: &Manifest, args: &mut Vec<OsString>) {
    apply_defaults(&manifest.python.groups, &manifest.python.extras, args);
}

fn apply_defaults(default_groups: &[String], default_extras: &[String], args: &mut Vec<OsString>) {
    let mut groups = true;
    let mut extras = true;
    let mut at = args.len();
    for (index, arg) in args.iter().enumerate() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        match text.split('=').next().unwrap_or_default() {
            "--" => {
                at = index;
                break;
            }
            "--only-dev" | "--only-group" => return,
            "--dev"
            | "--no-dev"
            | "--group"
            | "--no-group"
            | "--no-default-groups"
            | "--all-groups" => groups = false,
            "--extra" | "--all-extras" | "--no-extra" => extras = false,
            _ => {}
        }
    }
    let mut defaults = Vec::<OsString>::new();
    if groups {
        for name in default_groups {
            defaults.extend(["--group".into(), name.into()]);
        }
    }
    if extras {
        for name in default_extras {
            defaults.extend(["--extra".into(), name.into()]);
        }
    }
    args.splice(at..at, defaults);
}

pub(super) fn update_args(args: &[OsString]) -> Vec<OsString> {
    let mut out = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        if !text.starts_with('-') {
            out.push("--upgrade-package".into());
        }
        out.push(arg.clone());
        match text.as_ref() {
            "--group" | "--only-group" | "--no-group" | "--extra" | "--no-extra" | "--index"
            | "--default-index" | "--index-url" | "--extra-index-url" | "-i" | "--find-links"
            | "-f" | "--cache-dir" | "--config-file" | "-p" | "--python" | "--upgrade-package"
            | "-P" | "--upgrade-group" => {
                out.extend(iter.next().cloned());
            }
            "--offline"
            | "--exact"
            | "--inexact"
            | "--dry-run"
            | "-v"
            | "-q"
            | "--quiet"
            | "--verbose"
            | "--dev"
            | "--no-dev"
            | "--only-dev"
            | "--no-default-groups"
            | "--all-groups"
            | "--all-extras" => {}
            // Leave other uv options and their possible values intact.
            _ if text.starts_with('-') && !text.contains('=') => {
                out.extend(iter.cloned());
                break;
            }
            _ => {}
        }
    }
    if !out.iter().any(|arg| {
        let arg = arg.to_string_lossy();
        arg.starts_with("--upgrade") || arg.starts_with("-P") || arg == "-U"
    }) {
        out.insert(0, "--upgrade".into());
    }
    out
}

// uv remove's --group/--optional select the entry to edit, not the set
// to install. Carry the user's installer, cache and network settings over
// to a separate frozen sync. Package names and resolver choices stay behind.
fn removal_sync_args(args: &[OsString]) -> Vec<OsString> {
    let mut out = vec![OsString::from("--frozen")];
    let mut iter = args.iter().take_while(|arg| *arg != "--");
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        let key = text.split('=').next().unwrap_or_default();
        if !key.starts_with('-')
            || matches!(
                key,
                "--dev"
                    | "--optional"
                    | "--group"
                    | "--locked"
                    | "--upgrade"
                    | "-U"
                    | "--upgrade-group"
                    | "--upgrade-package"
            )
            || key.starts_with("-P")
        {
            continue;
        }
        out.push(arg.clone());
        let valued = [
            "--index",
            "--default-index",
            "-i",
            "--index-url",
            "--extra-index-url",
            "-f",
            "--find-links",
            "--index-strategy",
            "--keyring-provider",
            "--resolution",
            "--prerelease",
            "--prerelease-package",
            "--fork-strategy",
            "--exclude-newer",
            "--exclude-newer-package",
            "--no-sources-package",
            "--reinstall-package",
            "--link-mode",
            "-C",
            "--config-setting",
            "--config-settings-package",
            "--no-build-isolation-package",
            "--no-build-package",
            "--no-binary-package",
            "--cache-dir",
            "--refresh-package",
            "--color",
            "--allow-insecure-host",
            "--config-file",
        ];
        if !text.contains('=') && valued.contains(&key) {
            out.extend(iter.next().cloned());
        }
    }
    out
}

fn enabled(key: &str) -> bool {
    env::var_os(key).is_some_and(|value| {
        !matches!(
            value.to_string_lossy().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "off" | "no"
        )
    })
}

/// uv does not expose a download-only sync. Give it a disposable environment
/// with the same lock, ABI, groups and extras as a real sync. The shared uv
/// cache outlives this environment and the user's .venv is never consulted.
fn fetch(root: &Path, command: &mut Command, args: &[OsString]) -> Result<ExitCode> {
    if enabled("UV_NO_CACHE") {
        bail!("ulang fetch requires a persistent uv cache. Unset UV_NO_CACHE first.");
    }
    if enabled("UV_NO_INSTALL_LOCAL") {
        bail!("unset UV_NO_INSTALL_LOCAL so ulang fetch can cache local wheels");
    }
    select(command, root)?;
    let scratch = tempfile::Builder::new()
        .prefix("ulang-fetch-")
        .tempdir()
        .into_diagnostic()?;
    let staging = scratch
        .path()
        .canonicalize()
        .into_diagnostic()?
        .join("venv");
    command
        .env("UV_PROJECT_ENVIRONMENT", staging)
        .args(["--no-install-project", "--no-compile-bytecode"]);
    // Avoid copying entire ML wheels when the temporary directory and the
    // cache are on different filesystems. No links survive the command.
    #[cfg(unix)]
    command.args(["--link-mode", "symlink"]);
    if has(args, "--frozen") {
        if !has(args, "--offline") {
            command.arg("--offline");
        }
    } else if !has(args, "--locked") {
        command.arg("--locked");
    }
    let quiet = has(args, "--quiet") || has(args, "-q");
    if !quiet {
        // uv's install summary refers to the disposable environment.
        command.arg("--quiet");
    }
    let status = run(command.args(args))?;
    scratch.close().into_diagnostic()?;
    if !quiet && status == ExitCode::SUCCESS {
        diagnostic(format!(
            "Cached Python dependencies for CPython {}",
            version()
        ))?;
    }
    Ok(status)
}

pub(super) fn project(
    root: &Path,
    manifest: &Manifest,
    action: &str,
    args: &[OsString],
) -> Result<ExitCode> {
    let root = root.canonicalize().into_diagnostic()?;
    let venv = root.join(".venv");
    let mut command = scoped();
    match action {
        "list" | "outdated" => {
            command.args(["pip", "list"]);
        }
        "check-env" => {
            command.args(["pip", "check"]);
        }
        "update" | "ensure" | "fetch" => {
            command.arg("sync");
        }
        _ => {
            command.arg(action);
        }
    }
    if has(args, "--help") || has(args, "-h") {
        return run(command.arg("--help"));
    }
    let mut validated = validate_args(action, args)?;
    match action {
        "sync" | "update" | "export" | "fetch" => apply_selection(manifest, &mut validated),
        // uv tree displays all extras and accepts only group selectors.
        "tree" => apply_defaults(&manifest.python.groups, &[], &mut validated),
        _ => {}
    }
    let args = validated.as_slice();
    if action == "fetch" {
        return fetch(&root, &mut command, args);
    }
    let existed = check_environment(&venv)?;
    if matches!(action, "list" | "outdated" | "check-env") {
        if !existed {
            bail!("no project .venv. Run ulang sync or ulang venv first.");
        }
        if action == "outdated" {
            if !has(args, "--outdated") {
                command.arg("--outdated");
            }
        } else if !has(args, "--offline") && !has(args, "--outdated") {
            command.arg("--offline");
        }
        return run(command
            .arg("--python")
            .arg(u_project::environment_interpreter(&venv))
            .args(args));
    }
    if action == "venv" {
        if existed {
            bail!(
                "{} already exists. Use ulang sync to update it.",
                venv.display()
            );
        }
        if ["-c", "--clear", "--force"]
            .iter()
            .any(|flag| has(args, flag))
        {
            bail!("ulang venv does not replace environments");
        }
        return launch(
            command.arg(&venv).arg("--no-project").args(args),
            &venv,
            existed,
            true,
        );
    }

    let path = root.join("pyproject.toml");
    let name = &manifest.package.name;
    let created = !exists(&path)?;
    if created {
        if action != "add" || has(args, "--locked") || has(args, "--dry-run") {
            bail!(
                "no pyproject.toml in {}. Run ulang add <package> first.",
                root.display()
            );
        }
        if !init(&root, name)? {
            bail!("pyproject.toml changed during initialization. Retry the command.");
        }
    }
    let result = (|| {
        select(&mut command, &root)?;
        if (has(args, "--locked") || has(args, "--frozen") && !matches!(action, "add" | "remove"))
            && !root.join("uv.lock").is_file()
        {
            bail!("uv.lock is missing. Run ulang lock first.");
        }
        let mut args = match action {
            "add" => spec::add_args(args),
            "lock" => args
                .iter()
                .map(|arg| match arg.to_str() {
                    Some("--locked") => "--check".into(),
                    Some("--frozen") => "--check-exists".into(),
                    _ => arg.clone(),
                })
                .collect(),
            "update" => update_args(args),
            _ => args.to_vec(),
        };
        selection::validate(&root, action, &args)?;
        let exact = has(&args, "--exact");
        if exact && matches!(action, "remove" | "sync" | "update" | "add") {
            if has(&args, "--inexact") {
                bail!("choose either --exact or --inexact");
            }
            args.retain(|arg| arg != "--exact");
            if action == "add" {
                command.args(["--bounds", "exact"]);
            }
        }
        let preserve = existed && !exact && !owned(&venv)?;
        match action {
            "ensure" => {
                command.args(["--quiet", "--inexact"]);
            }
            "sync" | "update" if preserve && !has(&args, "--inexact") => {
                command.arg("--inexact");
            }
            // uv remove has no inexact mode and can prune unrelated packages.
            "remove" if preserve && !has(&args, "--no-sync") && !has(&args, "--frozen") => {
                diagnostic(
                    "Preserving existing .venv. Updating dependencies only. Run ulang sync --exact to prune unlisted packages.",
                )?;
                args.insert(0, "--no-sync".into());
            }
            "tree" | "export" | "audit" if !has(&args, "--locked") && !has(&args, "--frozen") => {
                command.arg("--frozen");
            }
            _ => {}
        }
        let syncing = match action {
            "add" | "remove" => !has(&args, "--no-sync") && !has(&args, "--frozen"),
            "sync" | "update" | "ensure" => !has(&args, "--check") && !has(&args, "--dry-run"),
            _ => false,
        };
        if action == "remove"
            && syncing
            && existed
            && (!manifest.python.groups.is_empty() || !manifest.python.extras.is_empty())
            && owned(&venv)?
            && env::var_os("UV_NO_SYNC").is_none()
            && env::var_os("UV_FROZEN").is_none()
        {
            let status = run(command.arg("--no-sync").args(&args))?;
            if status != ExitCode::SUCCESS {
                return Ok(status);
            }
            return project(&root, manifest, "sync", &removal_sync_args(&args));
        }
        let key = if action == "ensure" && !has(&args, "--frozen") {
            let project = fs::read_to_string(&path).into_diagnostic()?;
            Some(sync_key(manifest, &project)?)
        } else {
            None
        };
        let status = if action == "add"
            && let Some(i) = args
                .iter()
                .take_while(|a| *a != "--")
                .position(|a| a == "--torch-cpu")
        {
            args.remove(i);
            torch::add(&path, args, |args| {
                launch(command.args(args), &venv, existed, syncing)
            })?
        } else {
            launch(command.args(args), &venv, existed, syncing)?
        };
        if status == ExitCode::SUCCESS
            && let Some(key) = key
            && owned(&venv)?
            && let Err(err) = record_ensure(&venv, &key)
        {
            diagnostic(format!("warning: could not record automatic sync ({err})"))?;
        }
        Ok(status)
    })();
    // uv rolls back failed edits. Undo only our own empty bootstrap file,
    // never any pre-existing or concurrently edited metadata.
    if created
        && !matches!(result, Ok(ExitCode::SUCCESS))
        && !root.join("uv.lock").exists()
        && fs::read_to_string(&path).ok().as_ref() == Some(&template(name)?)
    {
        fs::remove_file(path).into_diagnostic()?;
    }
    result
}

#[cfg(feature = "python")]
pub(super) fn with_packages(
    root: Option<&Path>,
    requirements: &[String],
    command: &Command,
    offline: bool,
    project_options: &[OsString],
) -> Result<ExitCode> {
    let mut child = scoped();
    child.args(["run", "--isolated"]);
    if offline {
        child.arg("--offline");
    }
    if let Some(root) = root
        && exists(&root.join("pyproject.toml"))?
    {
        let root = root.canonicalize().into_diagnostic()?;
        select(&mut child, &root)?;
        child.args(project_options);
        if !has(project_options, "--locked")
            && !has(project_options, "--frozen")
            && root.join("uv.lock").is_file()
        {
            child.arg("--frozen");
        }
    } else {
        child.arg("--no-project");
    }
    for spec in requirements {
        let translated = spec::requirement(spec);
        child
            .arg("--with")
            .arg(translated.as_deref().unwrap_or(spec));
    }
    if let Some(dir) = command.get_current_dir() {
        child.current_dir(dir);
    }
    for (key, value) in command.get_envs() {
        if let Some(value) = value {
            child.env(key, value);
        } else {
            child.env_remove(key);
        }
    }
    child
        .env("ULANG_EPHEMERAL", "1")
        .arg("--")
        .arg(command.get_program())
        .args(command.get_args());
    run(&mut child)
}
