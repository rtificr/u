//! Offline release checks and immutable local registry operations.
#[cfg(test)]
mod tests;

use super::{files, git, registry};
use crate::{diagnostics, output};
use clap::Parser;
use miette::{IntoDiagnostic, Result, WrapErr, bail, miette};
use serde_json::json;
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
};
use u_project::{Overlays, analyze_many, package::Manifest, source_files};

fn location(
    explicit: Option<PathBuf>,
    variable: impl Fn(&str) -> Option<OsString>,
) -> Result<PathBuf> {
    let get = |name| variable(name).filter(|s| !s.is_empty()).map(PathBuf::from);
    if let Some(path) = explicit.or_else(|| get("ULANG_REGISTRY")) {
        if path.as_os_str().is_empty() {
            bail!("expected a registry directory");
        }
        return Ok(path);
    }
    let data = get("XDG_DATA_HOME")
        .filter(|p| p.is_absolute())
        .or_else(|| get("HOME").map(|p| p.join(".local/share")))
        .ok_or_else(|| miette!("set ULANG_REGISTRY or pass --registry DIRECTORY"))?;
    Ok(data.join("ulang/registry"))
}

pub(super) fn registry_path(explicit: Option<PathBuf>) -> Result<PathBuf> {
    location(explicit, |key| env::var_os(key))
}

#[derive(Parser)]
#[command(name = "ulang search", no_binary_name = true)]
struct Search {
    query: Option<String>,
    #[arg(long)]
    registry: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

pub(super) fn search(args: Vec<OsString>) -> Result<ExitCode> {
    let opts = Search::try_parse_from(args).into_diagnostic()?;
    let path = registry_path(opts.registry)?;
    let found = registry::search(&path, opts.query.as_deref().unwrap_or(""))?;
    if opts.json {
        let rows: Vec<_> = found
            .iter()
            .map(|(name, version)| json!({"name": name, "version": version.to_string()}))
            .collect();
        output::line(json!(rows))?;
    } else {
        for (name, version) in found {
            output::line(format_args!("{name} {version}"))?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Parser)]
struct Release {
    #[arg(long)]
    out_dir: Option<PathBuf>,
    #[arg(long)]
    registry: Option<PathBuf>,
    #[arg(long, alias = "frozen")]
    locked: bool,
    // All release checks are offline, including when this flag is omitted.
    #[arg(long)]
    offline: bool,
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    json: bool,
}

fn check_dependencies(manifest: &Manifest) -> Result<()> {
    for (name, dep) in &manifest.dependencies {
        if dep.path.is_some() {
            bail!(
                "cannot release local path dependency {name:?}. Replace its path with a registry version"
            );
        }
        if let Some(url) = &dep.git {
            git::remote(url).wrap_err_with(|| {
                format!("dependency {name:?} needs a portable HTTPS or SSH Git URL")
            })?;
        }
    }
    Ok(())
}

fn checked_package(root: &Path, locked: bool) -> Result<registry::Archive> {
    let archive = registry::pack(root)?;
    // Analyze exactly the U sources being shipped, even if the editor saves
    // another revision or the source tree contains a nested project.
    let overlays: Overlays = archive
        .checked_files(true)?
        .into_iter()
        .map(|(name, text)| (root.join(name), text))
        .collect();
    let path = root.join("u.toml");
    let release = Manifest::parse(&path, &overlays[&path]).into_diagnostic()?;
    check_dependencies(&release)?;
    if locked || !release.dependencies.is_empty() {
        let (_, manifest) = files::manifest(root)?;
        if manifest.dependencies != release.dependencies {
            bail!("dependencies changed while preparing the release. Retry the command");
        }
        super::verify_native(root, &manifest).wrap_err(
            "verify locked dependencies before packaging. Run `ulang sync --native` first",
        )?;
    }
    let src = root.join("src");
    let files: Vec<_> = source_files(&src, true)
        .into_diagnostic()?
        .into_iter()
        .filter(|path| overlays.contains_key(path))
        .collect();
    let expected = overlays
        .keys()
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext == "u" || ext == "ui")
        })
        .count();
    if files.len() != expected {
        bail!("source files changed while preparing the release. Retry the command");
    }
    let graph = analyze_many(&files, &overlays);
    diagnostics::report(&graph)?;
    if let Some(path) = graph
        .sources
        .keys()
        .find(|p| p.starts_with(&src) && !overlays.contains_key(*p))
    {
        bail!(
            "imported module {} is excluded from the package",
            path.display()
        );
    }
    Ok(archive)
}

pub(super) fn project(root: &Path, action: &str, args: Vec<OsString>) -> Result<ExitCode> {
    let argv = std::iter::once(OsString::from(format!("ulang {action}"))).chain(args);
    let opts = Release::try_parse_from(argv).into_diagnostic()?;
    let publish = match action {
        "build" if opts.registry.is_none() => false,
        "publish" if opts.out_dir.is_none() => true,
        "build" => return Err(miette!("use --out-dir with build instead of --registry")),
        "publish" => return Err(miette!("use --registry with publish instead of --out-dir")),
        _ => return Err(miette!("unsupported distribution action")),
    };
    let root = root.canonicalize().into_diagnostic()?;
    let archive = checked_package(&root, opts.locked)?;
    let mut reused = false;
    let path = if publish {
        let dir = registry_path(opts.registry)?;
        if opts.dry_run {
            if registry::versions(&dir, &archive.name)?.contains(&archive.version) {
                bail!("{} {} is already published", archive.name, archive.version);
            }
            registry::file(&dir, &archive.name, &archive.version)
        } else {
            registry::publish(&dir, &archive)?
        }
    } else {
        let dir = opts.out_dir.unwrap_or_else(|| root.join("dist"));
        if dir.as_os_str().is_empty() {
            bail!("expected an output directory");
        }
        let path = dir.join(format!("{}-{}.upkg", archive.name, archive.version));
        if files::present(&path)? {
            if registry::load(&path)?.bytes != archive.bytes {
                bail!(
                    "refusing to overwrite {}. Bump the version or choose a new --out-dir",
                    path.display()
                );
            }
            reused = true;
        } else if !opts.dry_run {
            archive.write(&path)?;
        }
        path
    };
    if opts.json {
        output::line(json!({
            "name": archive.name,
            "version": archive.version.to_string(),
            "sha256": archive.sha256,
            "path": path.display().to_string(),
            "dry_run": opts.dry_run,
            "reused": reused,
        }))?;
    } else {
        let verb = match (opts.dry_run, publish, reused) {
            (true, _, _) => "would write",
            (_, true, _) => "published",
            (_, _, true) => "reused",
            _ => "built",
        };
        output::diagnostic(format_args!(
            "{verb} {} {} (sha256 {})",
            archive.name, archive.version, archive.sha256
        ))?;
        output::line(path.display())?;
    }
    Ok(ExitCode::SUCCESS)
}
