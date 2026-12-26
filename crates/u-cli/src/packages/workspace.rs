//! Explicit workspace selection only. Ordinary commands and uv passthrough
//! never pay for a workspace scan, and the manifest cannot define commands.
use super::files;
use crate::output;
use clap::{ArgMatches, Args, parser::ValueSource};
use miette::{IntoDiagnostic, Result, WrapErr, bail, miette};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};
use u_project::package::{Manifest, Workspace, virtual_workspace};

const TEMPLATE: &str = "[workspace]\nmembers = [\"packages/*\"]\n";
const LIMIT: usize = 4096;

pub(super) fn create(path: &Path, new: bool) -> Result<()> {
    if new && path.symlink_metadata().is_ok() {
        bail!(
            "cannot create {}: already exists. Use `ulang init --workspace` in an existing directory.",
            path.display()
        );
    }
    if !files::directory(path, false)? {
        fs::create_dir_all(path).into_diagnostic()?;
    }
    let config = path.join("u.toml");
    if files::present(&config)? {
        bail!(
            "{} already exists. Add [workspace] to the existing manifest to include this package.",
            config.display()
        );
    }
    if files::present(&path.join("u.lock"))? {
        bail!("a u.lock already exists. Restore the corresponding u.toml first.");
    }
    files::directory(&path.join("packages"), true)?;
    files::replace(&config, None, TEMPLATE)?;
    output::diagnostic(format_args!("created U workspace in {}", path.display()))?;
    output::diagnostic("From its root, try `ulang new packages/app` and `ulang -p app run`.")
}

#[derive(Serialize)]
struct Member {
    name: String,
    version: Option<String>,
    path: String,
}

struct Members {
    root: PathBuf,
    packages: BTreeMap<String, Member>,
}

/// Search upwards from a member (or any of its subdirectories), stopping at
/// the editor's configured boundary. A nested workspace owns its own members.
fn discover(start: &Path) -> Result<Members> {
    let start = start.canonicalize().into_diagnostic()?;
    let boundary = env::var_os("ULANG_WORKSPACE_ROOT")
        .filter(|s| !s.is_empty())
        .map(|p| PathBuf::from(p).canonicalize().into_diagnostic())
        .transpose()?;
    for dir in start.ancestors().skip(usize::from(!start.is_dir())) {
        if boundary
            .as_deref()
            .is_some_and(|root| !dir.starts_with(root))
        {
            break;
        }
        let path = dir.join("u.toml");
        let Some(text) = files::read(&path)? else {
            continue;
        };
        if let Some(workspace) = virtual_workspace(&text) {
            return members(dir, &workspace, false);
        }
        if let Some(workspace) = Manifest::parse(&path, &text).into_diagnostic()?.workspace {
            return members(dir, &workspace, true);
        }
    }
    bail!(
        "no [workspace] found from {}. Try `ulang init --workspace` in a new project.",
        start.display()
    );
}

/// Patterns are relative portable directory names. A lone '*' matches one
/// directory, never a file, path separator, symlink or recursive descent.
fn components(pattern: &str) -> Result<Vec<&str>> {
    if pattern == "." {
        return Ok(vec![]);
    }
    let parts: Vec<_> = pattern
        .strip_prefix("./")
        .unwrap_or(pattern)
        .trim_end_matches('/')
        .split('/')
        .collect();
    if parts.len() > 32
        || parts.iter().any(|s| {
            matches!(*s, "" | "." | ".." | ".u" | ".git" | ".venv")
                || s.contains(['\\', ':', '\0', '?', '[', ']'])
                || s.contains('*') && *s != "*"
        })
    {
        bail!(
            "invalid workspace path {pattern:?}. Use relative directories and a single * per wildcard component."
        );
    }
    Ok(parts)
}

fn excluded(path: &Path, exclusions: &[Vec<&str>]) -> bool {
    exclusions.iter().any(|parts| {
        parts.len() == path.components().count()
            && parts
                .iter()
                .zip(path.iter())
                .all(|(part, name)| *part == "*" || name == *part)
    })
}

fn expand(root: &Path, pattern: &str, exclusions: &[Vec<&str>]) -> Result<Vec<PathBuf>> {
    let mut dirs = vec![PathBuf::new()];
    let parts = components(pattern)?;
    let wildcard = parts.contains(&"*");
    for part in parts {
        let mut next = Vec::new();
        for dir in dirs {
            if part == "*" {
                for item in fs::read_dir(root.join(&dir)).into_diagnostic()? {
                    let item = item.into_diagnostic()?;
                    let name = item.file_name();
                    if name.to_string_lossy().starts_with('.') {
                        continue;
                    }
                    let child = dir.join(name);
                    if excluded(&child, exclusions) {
                        continue;
                    }
                    let ty = item.file_type().into_diagnostic()?;
                    if ty.is_symlink() {
                        bail!("refusing workspace symlink {}", child.display());
                    }
                    if ty.is_dir() {
                        next.push(child);
                        if next.len() > LIMIT {
                            bail!("too many matches for workspace pattern {pattern:?}");
                        }
                    }
                }
            } else {
                let child = dir.join(part);
                if excluded(&child, exclusions) {
                    continue;
                }
                if files::directory(&root.join(&child), false)? {
                    next.push(child);
                } else if !wildcard {
                    bail!("missing workspace directory {}", child.display());
                }
            }
        }
        dirs = next;
    }
    let mut result = Vec::new();
    for path in dirs {
        if excluded(&path, exclusions) {
            continue;
        }
        if files::present(&root.join(&path).join("u.toml"))? {
            result.push(path);
        } else if !wildcard {
            bail!("workspace member {} has no u.toml", path.display());
        }
    }
    Ok(result)
}

fn members(root: &Path, config: &Workspace, include_root: bool) -> Result<Members> {
    let exclusions = config
        .exclude
        .iter()
        .map(|s| components(s))
        .collect::<Result<Vec<_>>>()?;
    let mut paths = BTreeSet::new();
    for pattern in &config.members {
        for path in expand(root, pattern, &exclusions)? {
            if !paths.insert(path.clone()) {
                bail!("duplicate workspace member {}", path.display());
            }
            if paths.len() > LIMIT {
                bail!("workspace exceeds {LIMIT} packages");
            }
        }
    }
    if include_root && !excluded(Path::new(""), &exclusions) {
        paths.insert(PathBuf::new());
    }
    let mut packages = BTreeMap::new();
    for relative in paths {
        let dir = root.join(relative).canonicalize().into_diagnostic()?;
        if !dir.starts_with(root) {
            bail!("workspace member escaped {}", root.display());
        }
        let path = files::relative(root, &dir)?;
        let (_, manifest) = files::manifest(&dir)?;
        let name = manifest.package.name;
        let member = Member {
            name: name.clone(),
            version: manifest.package.version,
            path: path.clone(),
        };
        if let Some(old) = packages.insert(name.clone(), member) {
            bail!(
                "duplicate workspace package {name:?} in {} and {path}",
                old.path
            );
        }
    }
    Ok(Members {
        root: root.to_owned(),
        packages,
    })
}

#[derive(Args)]
pub(crate) struct List {
    /// List packages in name order (the default).
    #[arg(value_parser = ["list"])]
    command: Option<String>,
    /// Emit an array of names, versions and workspace-relative paths.
    #[arg(long)]
    json: bool,
    /// Search from this directory or u.toml.
    #[arg(long, visible_alias = "manifest-path", value_name = "PATH")]
    project: Option<PathBuf>,
}

pub(super) fn list(options: List) -> Result<ExitCode> {
    let members = discover(options.project.as_deref().unwrap_or(Path::new(".")))?;
    if options.json {
        output::line(serde_json::json!(
            members.packages.values().collect::<Vec<_>>()
        ))?;
    } else {
        for member in members.packages.values() {
            let version = member
                .version
                .as_deref()
                .map(|v| format!(" v{v}"))
                .unwrap_or_default();
            output::line(format_args!("{}{version}\t{}", member.name, member.path))?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Args)]
pub(crate) struct Project {
    /// Select one workspace member by its package name.
    #[arg(
        short = 'p',
        long,
        value_name = "NAME",
        conflicts_with = "manifest_path"
    )]
    package: Option<String>,
    /// Run from the package directory containing this u.toml.
    #[arg(long, value_name = "PATH")]
    manifest_path: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct Projects {
    #[command(flatten)]
    project: Project,
    /// Visit every workspace member in package-name order.
    #[arg(long, conflicts_with_all = ["package", "manifest_path"])]
    workspace: bool,
}

pub(crate) enum Target<'a> {
    Package(&'a str),
    Workspace,
    Manifest(&'a Path),
}

impl Project {
    pub(crate) fn target(&self) -> Option<Target<'_>> {
        self.package
            .as_deref()
            .map(Target::Package)
            .or_else(|| self.manifest_path.as_deref().map(Target::Manifest))
    }
}

impl Projects {
    pub(crate) fn target(&self) -> Option<Target<'_>> {
        if self.workspace {
            Some(Target::Workspace)
        } else {
            self.project.target()
        }
    }
}

/// Keep the original prefix syntax independent of the subcommand parser.
/// In particular, package operations and uv retain every argument verbatim.
pub(crate) fn prefix(args: &[OsString]) -> Result<(Option<Target<'_>>, &[OsString])> {
    let Some(flag) = args.first().and_then(|s| s.to_str()) else {
        return Ok((None, args));
    };
    match flag {
        "--workspace" => Ok((Some(Target::Workspace), &args[1..])),
        "-p" | "--package" => {
            let name = args
                .get(1)
                .and_then(|arg| arg.to_str())
                .ok_or_else(|| miette!("supply a workspace package name after {flag}"))?;
            Ok((Some(Target::Package(name)), &args[2..]))
        }
        _ => match flag.strip_prefix("--package=") {
            Some(name) => Ok((Some(Target::Package(name)), &args[1..])),
            None => Ok((None, args)),
        },
    }
}

/// Only run/check/test/fmt have a selector after the command. Forward their
/// parsed arguments, omitting that selector so neither the member process nor
/// a later --with child selects the workspace again. Clap indices are not argv
/// offsets (e.g. -papp and --code=...), so use raw OS values from the parser.
pub(crate) fn member_args(command: &clap::Command, matches: &ArgMatches) -> Result<Vec<OsString>> {
    let (name, args) = matches
        .subcommand()
        .ok_or_else(|| miette!("expected a command"))?;
    let spec = command
        .find_subcommand(name)
        .ok_or_else(|| miette!("unknown command {name}"))?;
    let mut argv = vec![OsString::from(name)];
    let mut positional = Vec::new();
    for arg in spec.get_arguments() {
        let id = arg.get_id().as_str();
        if matches!(id, "package" | "workspace" | "manifest_path")
            || args.value_source(id) != Some(ValueSource::CommandLine)
        {
            continue;
        }
        if arg.is_positional() {
            if arg.is_last_set() {
                positional.push(OsString::from("--"));
            }
            for value in args.get_raw(id).into_iter().flatten() {
                if !arg.is_last_set() && value != "-" && value.to_string_lossy().starts_with('-') {
                    positional.push(OsString::from("--"));
                }
                positional.push(value.to_owned());
            }
            continue;
        }
        let option = arg
            .get_long()
            .ok_or_else(|| miette!("cannot forward {id}"))?;
        if arg.get_action().takes_values() {
            for value in args.get_raw(id).into_iter().flatten() {
                let mut token = OsString::from(format!("--{option}="));
                token.push(value);
                argv.push(token);
            }
        } else {
            argv.push(format!("--{option}").into());
        }
    }
    argv.extend(positional);
    Ok(argv)
}

fn invoke(dir: &Path, argv: &[OsString]) -> Result<ExitCode> {
    let status = Command::new(env::current_exe().into_diagnostic()?)
        .current_dir(dir)
        .args(argv)
        .status()
        .into_diagnostic()
        .wrap_err_with(|| format!("running ulang in {}", dir.display()))?;
    Ok(ExitCode::from(
        status
            .code()
            .and_then(|s| u8::try_from(s).ok())
            .unwrap_or(1),
    ))
}

pub(crate) fn dispatch(target: Target<'_>, argv: &[OsString]) -> Result<ExitCode> {
    let selected = match target {
        Target::Manifest(path) => {
            let dir = files::root(Some(path.to_owned()))?;
            files::manifest(&dir)?;
            return invoke(&dir, argv);
        }
        Target::Package(name) => Some(name),
        Target::Workspace => None,
    };
    if let Some(name) = selected
        && !u_project::valid_name(name)
    {
        bail!("invalid workspace package name {name:?}");
    }
    let Some(action) = argv.first().and_then(|s| s.to_str()) else {
        bail!("supply a command, e.g. `ulang -p app run` or `ulang --workspace test`");
    };
    let all_packages = matches!(
        action,
        "sync"
            | "lock"
            | "fetch"
            | "update"
            | "upgrade"
            | "tree"
            | "list"
            | "build"
            | "package"
            | "check-env"
            | "outdated"
            | "audit"
            | "metadata"
    );
    let one_package = matches!(
        action,
        "add"
            | "install"
            | "remove"
            | "rm"
            | "uninstall"
            | "publish"
            | "export"
            | "venv"
            | "version"
            | "vendor"
    );
    if selected.is_none()
        && !all_packages
        && !matches!(action, "test" | "check" | "fmt" | "info" | "doc")
    {
        bail!("choose a single member with `ulang -p NAME {action}`");
    }
    if selected.is_none()
        && action == "doc"
        && argv.iter().skip(1).filter_map(|a| a.to_str()).any(|s| {
            s.starts_with("-o")
                || matches!(
                    s.split('=').next(),
                    Some("--out-dir" | "--path" | "--open" | "--std")
                )
        })
    {
        bail!(
            "select a single package with `ulang -p NAME doc` for an explicit documentation target"
        );
    }
    // Do not run commands repeatedly against an explicitly overridden project,
    // or consume options belonging to scripts and uv passthrough commands.
    if (all_packages || one_package)
        && argv
            .iter()
            .take_while(|a| *a != "--")
            .filter_map(|a| a.to_str())
            .any(|s| matches!(s.split('=').next(), Some("--project" | "--manifest-path")))
    {
        bail!("choose a workspace selector or an explicit --project / --manifest-path");
    }
    let members = discover(Path::new("."))?;
    if let Some(name) = selected
        && !members.packages.contains_key(name)
    {
        bail!("unknown workspace package {name:?}. See `ulang workspace list`.");
    }
    if members.packages.is_empty() {
        bail!("no workspace members. Try `ulang new packages/app`.");
    }
    let json_docs = selected.is_none() && action == "doc" && argv.iter().any(|arg| arg == "--json");
    let mut references = Vec::<serde_json::Value>::new();
    for member in members
        .packages
        .values()
        .filter(|m| selected.is_none_or(|name| name == m.name))
    {
        let dir = members.root.join(&member.path);
        if dir.canonicalize().into_diagnostic()? != dir
            || files::manifest(&dir)?.1.package.name != member.name
        {
            bail!("workspace member {} changed during selection", member.name);
        }
        if selected.is_none() {
            output::diagnostic(format_args!("[{}] {action}", member.name))?;
        }
        if json_docs {
            let reply = Command::new(env::current_exe().into_diagnostic()?)
                .current_dir(&dir)
                .args(argv)
                .stderr(std::process::Stdio::inherit())
                .output()
                .into_diagnostic()?;
            if !reply.status.success() {
                return Ok(ExitCode::FAILURE);
            }
            references.push(serde_json::from_slice(&reply.stdout).into_diagnostic()?);
            continue;
        }
        let status = invoke(&dir, argv)?;
        if status != ExitCode::SUCCESS {
            return Ok(status);
        }
    }
    if json_docs {
        output::line(serde_json::to_string_pretty(&references).into_diagnostic()?)?;
    }
    Ok(ExitCode::SUCCESS)
}
