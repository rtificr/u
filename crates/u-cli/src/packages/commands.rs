use super::{cache, create::Create, distribute, files, native, python};
use crate::output;
use clap::{Args, CommandFactory, Subcommand};
use miette::{IntoDiagnostic, Result, bail, miette};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
};
use u_project::package::{Lock, Manifest};

/// Preserve uv's own command line, including future flags and non-UTF-8 paths.
#[derive(Args)]
pub(crate) struct Arguments {
    /// Package specs and options. Project commands accept --project DIR or --manifest-path PATH.
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "ARGS"
    )]
    args: Vec<OsString>,
}

#[derive(Subcommand)]
pub(crate) enum Commands {
    /// Create a project in a new directory, with src/main.u or --lib.
    New(Create),
    /// Initialize the current directory or a given path without replacing sources.
    Init(Create),
    /// List workspace members. Select one with -p NAME or all with --workspace before the command.
    #[command(
        after_help = "  ulang workspace list [--json]\n  ulang -p app run\n  ulang --workspace test"
    )]
    Workspace(super::workspace::List),
    /// Diagnose package installation, Python selection and shared caches.
    Doctor(super::doctor::Options),
    /// Add PyPI packages, or U libraries with --native, --path, --git or --registry.
    #[command(visible_alias = "install", after_help = ADD_HELP)]
    Add(Arguments),
    /// Remove Python requirements or --native U dependencies.
    #[command(visible_aliases = ["rm", "uninstall"], after_help = REMOVE_HELP)]
    Remove(Arguments),
    /// Resolve dependencies into u.lock and, for Python projects, uv.lock.
    #[command(after_help = LOCK_HELP)]
    Lock(Arguments),
    /// Synchronize U dependencies and the project's Python environment.
    #[command(after_help = SYNC_HELP)]
    Sync(Arguments),
    /// Upgrade all packages or selected names within their version requirements.
    #[command(visible_alias = "upgrade", after_help = UPDATE_HELP)]
    Update(Arguments),
    /// Show the dependency graph. Use --native --json for tools.
    #[command(after_help = TREE_HELP)]
    Tree(Arguments),
    /// List installed packages. Use --native for U, --format json for Python.
    #[command(after_help = VIEW_HELP)]
    List(Arguments),
    /// Show newer versions for installed packages.
    #[command(after_help = VIEW_HELP)]
    Outdated(Arguments),
    /// Export pinned requirements with uv, or the U lock as JSON (--native).
    #[command(after_help = VIEW_HELP)]
    Export(Arguments),
    /// Create an ABI-compatible project .venv.
    Venv(Arguments),
    /// Check installed Python package requirements with uv.
    CheckEnv(Arguments),
    /// Audit the project's locked Python packages against advisory data.
    Audit(Arguments),
    /// Cache locked U and Python dependencies for offline use.
    #[command(after_help = FETCH_HELP)]
    Fetch(Arguments),
    /// Copy locked U sources to a portable directory of archives.
    #[command(after_help = VENDOR_HELP)]
    Vendor(Arguments),
    /// Display U package metadata and the resolved dependency graph as JSON.
    #[command(after_help = VIEW_HELP)]
    Metadata(Arguments),
    /// Check and build a deterministic U source package in dist/.
    #[command(visible_alias = "package", after_help = BUILD_HELP)]
    Build(Arguments),
    /// Publish a version to a local U registry. No remote uploads.
    #[command(after_help = PUBLISH_HELP)]
    Publish(Arguments),
    /// Search names in a local U registry.
    #[command(after_help = SEARCH_HELP)]
    Search(Arguments),
    /// Print or set the package version in u.toml.
    #[command(after_help = VERSION_HELP)]
    Version(Arguments),
    /// Manage Python interpreters with uv (try python list).
    #[command(disable_help_flag = true)]
    Python(Arguments),
    /// Install, run and manage isolated tools with uv.
    #[command(disable_help_flag = true)]
    Tool(Arguments),
    /// Run a Python command-line tool in isolation, using uv tool run.
    #[command(disable_help_flag = true)]
    ToolRun(Arguments),
    /// Use uv's pip-compatible interface with its standard environment selection.
    #[command(disable_help_flag = true)]
    Pip(Arguments),
    /// Manage uv's cache or inspect U archives with --native dir, list, size or verify.
    #[command(disable_help_flag = true)]
    Cache(Arguments),
    /// Pass an exact command line to uv.
    #[command(disable_help_flag = true)]
    Uv(Arguments),
}

const ADD_HELP: &str = "  ulang add torch torchvision
  ulang add torch --torch-cpu
  ulang add numpy@2.3.1
  ulang add --dev pytest
  ulang add -r requirements.txt
  ulang add --native math@^1.2 --registry ./registry
  ulang add --path ../my-lib [--name local]
  ulang add --git URL [--rev COMMIT | --branch BRANCH | --tag TAG]
Bare names select PyPI (--pypi). uv manages pyproject.toml and uv.lock.
Use --torch-cpu for PyTorch CPU wheels without changing other packages' indexes.
Use --native, --path, --git or --registry for U packages in u.toml and u.lock.
Use --dev, --exact, --no-sync or --offline. See also 'ulang uv add --help'.";
const REMOVE_HELP: &str = "  ulang remove numpy
  ulang remove --native [--dev] math
Use --no-sync to edit and lock without installing.";
const LOCK_HELP: &str = "  ulang lock [--offline] [--check | --check-exists | --dry-run]
  ulang lock --native [--registry DIRECTORY] [-P NAME]
  ulang lock --python-only [--upgrade | --upgrade-package NAME]
Use --check to verify freshness or --check-exists to check for lockfiles.";
const SYNC_HELP: &str = "  ulang sync [--locked | --frozen] [--offline] [--check | --dry-run]
  ulang sync --native [--registry DIRECTORY] [--vendor DIRECTORY]
  ulang sync --python-only [--group GROUP] [--extra NAME] [--exact]
--locked refuses changes. --frozen requires an existing lock.
--exact allows uv to prune unrelated packages from an existing environment.";
const UPDATE_HELP: &str = "  ulang update [--offline] [--dry-run] [--no-sync]
  ulang update numpy
  ulang update --native [NAME ...] [--registry DIRECTORY]
Update all dependencies by default. --no-sync updates only the locks.
  ulang update -p my-lib
  ulang update -p numpy
Use -p or --package for either ecosystem. U names and aliases take precedence.
Use --native or --python-only to disambiguate. -P, --upgrade-package selects Python in a mixed project.";
const TREE_HELP: &str = "  ulang tree [--depth N] [--invert]
  ulang tree --native -p my-lib
  ulang tree --python-only --package numpy
Use -p or --package to focus on one package. U names and aliases take precedence.
Use --native or --python-only to disambiguate. Use --native --json for the U graph.";
const VIEW_HELP: &str = "Use --native for U packages and --python-only for Python packages.
Use --native --json for a U graph or 'ulang list --format json' for Python packages.";
const FETCH_HELP: &str = "  ulang fetch [--locked | --frozen] [--offline]
  ulang fetch --native [--registry DIRECTORY] [--vendor DIRECTORY]
  ulang fetch --python-only [--group GROUP] [--extra NAME] [--cache-dir DIRECTORY]
By default, fetch uses u.lock and, when pyproject.toml exists, uv.lock.
Run 'ulang lock' first. Fetch fills the shared caches without installing into
the project. --locked is the default. --frozen also implies --offline.
Use --pypi for Python only, --all-groups or --all-extras for optional dependencies,
and -q or --quiet for less output.";
const VENDOR_HELP: &str = "  ulang vendor [DIRECTORY] [--locked] [--offline]
Store the output alongside u.lock for offline sync with --vendor DIRECTORY.";
const BUILD_HELP: &str = "  ulang build [--out-dir DIRECTORY] [--locked] [--offline]
Creates a portable source archive from u.toml and src/. Set [package].version first.";
const PUBLISH_HELP: &str = "  ulang publish [--registry DIRECTORY] [--dry-run]
Versions are immutable. The default registry is local to your account.";
const SEARCH_HELP: &str = "  ulang search [QUERY] [--registry DIRECTORY] [--json]";
const VERSION_HELP: &str = "  ulang version [major | minor | patch | X.Y.Z]";

impl Commands {
    pub(crate) fn run(self) -> Result<ExitCode> {
        use Commands::*;
        let (action, arguments) = match self {
            New(options) => return options.run(true).map(|_| ExitCode::SUCCESS),
            Init(options) => return options.run(false).map(|_| ExitCode::SUCCESS),
            Workspace(a) => return super::workspace::list(a),
            Doctor(options) => return super::doctor::run(options),
            Add(a) => ("add", a),
            Remove(a) => ("remove", a),
            Lock(a) => ("lock", a),
            Sync(a) => ("sync", a),
            Update(a) => ("update", a),
            Tree(a) => ("tree", a),
            List(a) => ("list", a),
            Outdated(a) => ("outdated", a),
            Export(a) => ("export", a),
            Venv(a) => ("venv", a),
            CheckEnv(a) => ("check-env", a),
            Audit(a) => ("audit", a),
            Fetch(a) => ("fetch", a),
            Vendor(a) => ("vendor", a),
            Metadata(a) => ("metadata", a),
            Build(a) => ("build", a),
            Publish(a) => ("publish", a),
            Search(a) => ("search", a),
            Version(a) => ("version", a),
            Python(a) => return python::uv("python", &a.args),
            Tool(a) => return python::uv("tool", &a.args),
            ToolRun(mut a) => {
                a.args.insert(0, "run".into());
                return python::uv("tool", &a.args);
            }
            Pip(a) => return python::uv("pip", &a.args),
            Cache(mut a) => {
                if take_flag(&mut a.args, "--native") {
                    return cache::manage(a.args);
                }
                return python::uv("cache", &a.args);
            }
            Uv(a) => return python::uv("uv", &a.args),
        };
        project(action, arguments.args)
    }
}

fn has(args: &[OsString], flag: &str) -> bool {
    args.iter().take_while(|a| *a != "--").any(|a| {
        a == flag
            || a.to_str()
                .is_some_and(|s| s.strip_prefix(flag).is_some_and(|v| v.starts_with('=')))
    })
}

fn take_flag(args: &mut Vec<OsString>, flag: &str) -> bool {
    let pos = args
        .iter()
        .take_while(|a| *a != "--")
        .position(|a| a == flag);
    if let Some(i) = pos {
        args.remove(i);
    }
    pos.is_some()
}

fn take_path(args: &mut Vec<OsString>, flags: &[&str]) -> Result<Option<PathBuf>> {
    let mut found = None;
    for flag in flags {
        if let Some(i) = args
            .iter()
            .take_while(|a| *a != "--")
            .position(|a| has(std::slice::from_ref(a), flag))
        {
            if found.is_some() {
                bail!("specify only one of {}", flags.join(", "));
            }
            let value = args.remove(i);
            let path = if value == *flag {
                if args
                    .get(i)
                    .is_none_or(|arg| arg.to_string_lossy().starts_with('-'))
                {
                    bail!("{flag} requires a path");
                }
                PathBuf::from(args.remove(i))
            } else {
                PathBuf::from(value.to_str().unwrap().split_once('=').unwrap().1)
            };
            if path.as_os_str().is_empty() || has(args, flag) {
                bail!("supply one path for {flag}");
            }
            found = Some(path);
        }
    }
    Ok(found)
}

// The caller may select one of two different ecosystems with Cargo's
// -p NAME. Leave numeric interpreter selectors (-p 3.x) intact for uv.
fn cargo_selector(action: &str, args: &mut [OsString], native: bool) -> Result<Vec<String>> {
    let flag = if action == "tree" {
        "--package"
    } else {
        "--upgrade-package"
    };
    let mut selected = Vec::new();
    for index in 0..args.len() {
        if args[index] == "--" {
            break;
        }
        let Some(text) = args[index].to_str() else {
            continue;
        };
        let suffix = if let Some(value) = text.strip_prefix("-p") {
            let name = if value.is_empty() {
                args.get(index + 1).and_then(|s| s.to_str())
            } else {
                Some(value.trim_start_matches('='))
            };
            if !native
                && name.is_some_and(|s| {
                    s.starts_with("cpython@")
                        || !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                })
            {
                continue;
            }
            value
        } else if let Some(value) = text.strip_prefix("--package")
            && (value.is_empty() || value.starts_with('='))
        {
            value
        } else {
            continue;
        };
        let name = if suffix.is_empty() {
            args.get(index + 1).and_then(|s| s.to_str())
        } else {
            Some(suffix.trim_start_matches('='))
        };
        let Some(name) = name.filter(|n| !n.is_empty() && !n.starts_with('-')) else {
            bail!("supply a package name after -p or --package");
        };
        selected.push(name.to_owned());
        args[index] = if suffix.is_empty() {
            flag.into()
        } else {
            format!("{flag}={}", suffix.trim_start_matches('=')).into()
        };
    }
    Ok(selected)
}

// Use the same spelling for tree and update. Include transitive U packages
// without invoking either resolver or reading Python source.
fn native_selection(root: &Path, manifest: &Manifest, names: &[String]) -> Result<bool> {
    let path = root.join("u.lock");
    let lock = files::read(&path)?
        .map(|s| Lock::parse(&path, &s).into_diagnostic())
        .transpose()?;
    let mut native = 0;
    for name in names {
        if *name == manifest.package.name
            || manifest.dependencies.contains_key(name)
            || manifest.dev_dependencies.contains_key(name)
            || lock
                .as_ref()
                .is_some_and(|l| l.package.iter().any(|p| p.name == *name))
        {
            native += 1;
        }
    }
    if native != 0 && native != names.len() {
        bail!(
            "select U and Python packages in separate commands, or specify --native or --python-only"
        );
    }
    Ok(native != 0)
}

// Only an unqualified update can upgrade *both* graphs. In particular,
// -Pname, --upgrade-package=name and uv group selectors all target Python.
fn update_all(args: &[OsString]) -> bool {
    args.iter().all(|arg| {
        matches!(
            arg.to_str(),
            Some(
                "--upgrade"
                    | "-U"
                    | "--quiet"
                    | "-q"
                    | "--verbose"
                    | "-v"
                    | "--offline"
                    | "--dry-run"
                    | "--no-sync"
                    | "--exact"
                    | "--inexact"
            )
        )
    })
}

// A mixed view can print one graph before the other backend gets to
// validate its options. Route uv-specific views (including --format json)
// directly to uv, and let clap reject unknown flags on native-only views.
fn shared_view(action: &str, args: &[OsString]) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        let (flag, inline) = text
            .split_once('=')
            .map_or((text.as_ref(), false), |(flag, _)| (flag, true));
        match flag {
            "--quiet" | "-q" | "--offline" | "--json" => {}
            "--locked" | "--frozen" | "--invert" if action == "tree" => {}
            "--registry" | "--vendor" | "--depth" => {
                if !inline {
                    iter.next();
                }
            }
            _ => return false,
        }
    }
    true
}

fn common_args(view: bool, args: &mut Vec<OsString>) -> Result<Vec<OsString>> {
    let mut common = Vec::new();
    for flag in ["--registry", "--vendor"] {
        if let Some(path) = take_path(args, &[flag])? {
            common.extend([flag.into(), path.into_os_string()]);
        }
    }
    if view {
        common.extend(args.iter().cloned());
    } else {
        for flag in [
            "--offline",
            "--check",
            "--dry-run",
            "--locked",
            "--frozen",
            "--upgrade",
            "-U",
            "--quiet",
            "-q",
            "--no-sync",
        ] {
            if has(args, flag) {
                common.push(OsString::from(flag));
            }
        }
    }
    Ok(common)
}

// Resolving a native source can populate the cache. Validate both sets of
// flags up front, before letting either backend fetch anything.
fn validate_fetch(root: &Path, args: &[OsString], python: bool) -> Result<()> {
    use clap::{Arg, ArgAction, Command, builder::NonEmptyStringValueParser};

    if has(args, "--check") || has(args, "--dry-run") {
        bail!(
            "fetch populates caches. Use 'ulang lock --check' to verify lockfiles without fetching"
        );
    }
    if has(args, "--no-cache") || has(args, "-n") {
        bail!("fetch requires a persistent cache. Omit --no-cache or -n");
    }
    let flag = |id: &'static str| Arg::new(id).long(id).action(ArgAction::SetTrue);
    let path = |id: &'static str| {
        Arg::new(id)
            .long(id)
            .value_parser(clap::value_parser!(PathBuf))
    };
    let mut command = Command::new("ulang fetch")
        .arg(flag("offline"))
        .arg(flag("quiet").short('q'))
        .arg(flag("locked").conflicts_with("frozen"))
        .arg(flag("frozen"))
        .arg(path("registry"))
        .arg(path("vendor"));
    if python {
        let names = |id: &'static str| {
            Arg::new(id)
                .long(id)
                .action(ArgAction::Append)
                .value_parser(NonEmptyStringValueParser::new())
        };
        command = command
            .arg(path("cache-dir"))
            .arg(flag("dev").conflicts_with("no-dev"))
            .arg(flag("no-dev"))
            .arg(flag("only-dev").conflicts_with_all(["no-dev", "group", "extra", "all-extras"]))
            .arg(flag("no-default-groups"))
            .arg(flag("all-groups").conflicts_with_all(["only-group", "only-dev"]))
            .arg(names("group"))
            .arg(names("no-group"))
            .arg(names("only-group").conflicts_with_all(["group", "extra", "all-extras"]))
            .arg(flag("all-extras").conflicts_with("extra"))
            .arg(names("extra"))
            .arg(names("no-extra").requires("all-extras"));
    }
    command
        .try_get_matches_from(
            std::iter::once(OsString::from("ulang fetch")).chain(args.iter().cloned()),
        )
        .into_diagnostic()?;
    if python {
        if !files::present(&root.join("pyproject.toml"))? {
            bail!(
                "no pyproject.toml in {}. Run 'ulang add <package>' first",
                root.display()
            );
        }
        if !files::present(&root.join("uv.lock"))? {
            bail!("uv.lock is missing. Run 'ulang lock' first or use 'ulang fetch --native'");
        }
    }
    Ok(())
}

fn project(action: &str, mut args: Vec<OsString>) -> Result<ExitCode> {
    if has(&args, "--help") || has(&args, "-h") {
        let mut cli = crate::Cli::command();
        cli.build();
        let command = cli
            .find_subcommand_mut(action)
            .ok_or_else(|| miette!("unknown command {action}"))?;
        output::line(command.render_long_help())?;
        return Ok(ExitCode::SUCCESS);
    }
    let native = take_flag(&mut args, "--native") || take_flag(&mut args, "--u");
    let python = take_flag(&mut args, "--python-only") || take_flag(&mut args, "--pypi");
    if ["--native", "--u", "--python-only", "--pypi"]
        .iter()
        .any(|flag| has(&args, flag))
    {
        bail!("supply each package selector only once and without a value");
    }
    let project = take_path(&mut args, &["--project", "--manifest-path"])?;
    let special = matches!(
        action,
        "build" | "publish" | "search" | "version" | "metadata" | "vendor"
    );
    let native_source = has(&args, "--registry") || has(&args, "--vendor");
    let u_only = native
        || special
        || native_source && !matches!(action, "sync" | "lock" | "tree" | "fetch")
        || action == "add" && (has(&args, "--path") || has(&args, "--git"));
    if python && (u_only || native_source) {
        bail!("choose either --native or --python-only. U source options require U packages");
    }
    if u_only && matches!(action, "audit" | "venv" | "check-env") {
        bail!("{action} is a Python operation");
    }
    if action == "search" {
        if project.is_some() {
            bail!(
                "search is independent of a project. Select a registry with --registry DIRECTORY"
            );
        }
        return distribute::search(args);
    }
    let root = files::root(project)?;
    if matches!(action, "build" | "publish") {
        return distribute::project(&root, action, args);
    }
    let (_, manifest) = files::manifest(&root)?;
    let is_python = !u_only && files::present(&root.join("pyproject.toml"))?;
    let has_u = !manifest.dependencies.is_empty() || !manifest.dev_dependencies.is_empty();
    // Check the original spelling before lowering Cargo's selector. Both
    // spellings are valid together when the user chose just one backend.
    let upgrade_package = action == "update"
        && (has(&args, "--upgrade-package")
            || args
                .iter()
                .take_while(|arg| *arg != "--")
                .any(|arg| arg.to_string_lossy().starts_with("-P")));
    let selected = if matches!(action, "tree" | "update") {
        cargo_selector(action, &mut args, u_only)?
    } else {
        Vec::new()
    };
    let package = !selected.is_empty();
    let native_package =
        package && !python && is_python && has_u && native_selection(&root, &manifest, &selected)?;
    if native_package && upgrade_package {
        bail!(
            "select U and Python packages separately. Use 'ulang update -p my-lib' for U and 'ulang update -P numpy' for Python"
        );
    }
    if action == "update"
        && (package || upgrade_package)
        && (has(&args, "-U") || has(&args, "--upgrade"))
    {
        bail!("omit --upgrade or -U when selecting individual packages");
    }
    let u_only = u_only || native_package;
    let view = matches!(action, "tree" | "list" | "outdated" | "metadata" | "export");
    if action == "tree" {
        for arg in args.iter_mut().take_while(|arg| **arg != "--") {
            if let Some(suffix) = arg.to_str().and_then(|s| s.strip_prefix("-d")) {
                *arg = if suffix.is_empty() {
                    "--depth".into()
                } else {
                    format!("--depth={}", suffix.trim_start_matches('=')).into()
                };
            }
        }
    }
    let python_view = view && is_python && !shared_view(action, &args);
    // Unqualified names select PyPI. A project without Python metadata can
    // also remove an existing U dependency without a selector.
    let existing = !is_python
        && action == "remove"
        && args
            .iter()
            .take_while(|a| *a != "--")
            .filter_map(|a| a.to_str())
            .any(|name| {
                manifest.dependencies.contains_key(name)
                    || manifest.dev_dependencies.contains_key(name)
            });
    let run_native = u_only
        || native_source
        || !python
            && (existing
                || match action {
                    "sync" | "lock" | "fetch" => true,
                    "update" => !is_python || has_u && update_all(&args),
                    "tree" | "list" | "outdated" => !python_view && (has_u || !is_python),
                    _ => false,
                });
    let run_python = !u_only && (!run_native || is_python);
    if action == "fetch" {
        validate_fetch(&root, &args, run_python)?;
    }

    let locked = has(&args, "--locked");
    let frozen = has(&args, "--frozen");
    let check = has(&args, "--check");
    let exists = has(&args, "--check-exists");
    let preview = has(&args, "--dry-run");
    let no_sync = has(&args, "--no-sync");
    if locked && frozen {
        bail!("choose either --locked or --frozen");
    }
    if action == "update" && (locked || frozen || check) {
        bail!("update needs writable locks. Use 'ulang sync --locked' to keep locked versions");
    }
    if no_sync && !matches!(action, "add" | "remove" | "update") {
        bail!("--no-sync applies to add, remove and update");
    }
    if run_python
        && action == "update"
        && no_sync
        && [
            "--group",
            "--only-group",
            "--no-group",
            "--all-groups",
            "--no-default-groups",
            "--dev",
            "--only-dev",
            "--no-dev",
            "--extra",
            "--all-extras",
            "--no-extra",
        ]
        .iter()
        .any(|flag| has(&args, flag))
    {
        bail!(
            "the Python lock includes all groups and extras. Remove --no-sync to select groups or extras for installation"
        );
    }
    if check && !matches!(action, "lock" | "sync") {
        bail!("--check applies to lock and sync");
    }
    if exists && action != "lock" {
        bail!("--check-exists applies to lock");
    }
    if check && preview
        || action == "lock"
            && ((exists || frozen) && (check || locked || preview) || locked && preview)
    {
        bail!("select a single lock check or --dry-run");
    }
    if preview && run_python && matches!(action, "add" | "remove") {
        bail!("Python {action} does not support --dry-run");
    }
    if has(&args, "--json") {
        if run_native && run_python {
            bail!(
                "use --native --json for the U graph or 'ulang list --format json' for Python packages"
            );
        }
        if run_python
            && matches!(action, "tree" | "list" | "outdated")
            && take_flag(&mut args, "--json")
        {
            if has(&args, "--format") {
                bail!("choose either --json or --format");
            }
            args.insert(0, "--format=json".into());
        } else if run_python || !view && !preview {
            bail!("--json requires a package view or --dry-run");
        }
    }
    if run_native && action != "tree" && (has(&args, "--depth") || has(&args, "--invert")) {
        bail!("--depth and --invert apply to tree");
    }
    if run_native && run_python && view && python_view {
        bail!("select --python-only for Python view options, or --native for the U graph");
    }
    let readonly = view
        || matches!(action, "audit" | "check-env")
        || action == "fetch" && !run_native
        || check
        || preview
        || action == "lock" && (exists || locked || frozen)
        || action == "version" && args.is_empty();
    let _guard = (!readonly).then(|| files::guard(&root)).transpose()?;
    let mut native_args = match (run_native, run_python) {
        (true, true) => common_args(view, &mut args)?,
        (true, false) => args.clone(),
        _ => Vec::new(),
    };
    if run_native && action == "lock" && exists {
        if native_args.iter().any(|arg| {
            arg != "--check-exists" && arg != "--offline" && arg != "--quiet" && arg != "-q"
        }) {
            bail!("use --check-exists alone to check for lockfiles");
        }
        let path = root.join("u.lock");
        let text = files::read(&path)?
            .ok_or_else(|| miette!("u.lock is missing. Run 'ulang lock' first"))?;
        u_project::package::Lock::parse(&path, &text).into_diagnostic()?;
    } else if action == "lock" && (locked || frozen) && !check && !preview {
        native_args.push("--check".into());
    }
    let mut other = || {
        if !run_python {
            return Ok(ExitCode::SUCCESS);
        }
        if action == "add" && args.is_empty() {
            bail!("specify a package, e.g. 'ulang add torch' or 'ulang add --path ../lib'");
        }
        if run_native && has_u && view {
            output::diagnostic("Python packages")?;
        }
        if action == "update" && take_flag(&mut args, "--no-sync") {
            return python::project(&root, &manifest, "lock", &python::update_args(&args));
        }
        python::project(&root, &manifest, action, &args)
    };
    if run_native && !exists {
        native::project(&root, action, native_args, other)
    } else {
        other()
    }
}
