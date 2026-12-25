//! Metadata operations must work even with an incomplete dependency graph.
use miette::{IntoDiagnostic, Result, WrapErr, bail, miette};
use std::{
    env,
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use u_project::package::Manifest;

pub(super) fn discover(start: &Path) -> Result<Option<PathBuf>> {
    let start = u_project::canonical(start);
    let boundary = env::var_os("ULANG_WORKSPACE_ROOT")
        .filter(|p| !p.is_empty())
        .map(|p| PathBuf::from(p).canonicalize().into_diagnostic())
        .transpose()?;
    for path in start.ancestors().skip(usize::from(!start.is_dir())) {
        if boundary.as_deref().is_some_and(|b| !path.starts_with(b)) {
            break;
        }
        if present(&path.join("u.toml"))? {
            return Ok(Some(path.to_owned()));
        }
    }
    Ok(None)
}

pub(super) fn root(start: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(mut path) = start {
        if path.file_name().is_some_and(|s| s == "u.toml") {
            path.pop();
            if path.as_os_str().is_empty() {
                path.push(".");
            }
        }
        if !present(&path.join("u.toml"))? {
            bail!("no u.toml in {}", path.display());
        }
        return path.canonicalize().into_diagnostic();
    }
    let cwd = env::current_dir().into_diagnostic()?;
    discover(&cwd)?.ok_or_else(|| {
        miette!(
            "no u.toml found from {}. Run `ulang init` first.",
            cwd.display()
        )
    })
}

pub(super) fn manifest(root: &Path) -> Result<(String, Manifest)> {
    let path = root.join("u.toml");
    let text = read(&path)?.ok_or_else(|| miette!("missing {}", path.display()))?;
    let manifest = Manifest::parse(&path, &text).into_diagnostic()?;
    Ok((text, manifest))
}

pub(super) fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => {
            bail!(
                "expected a regular file (no symlinks) at {}",
                path.display()
            );
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(miette!("cannot inspect {}: {e}", path.display())),
    }
}

pub(super) fn read(path: &Path) -> Result<Option<String>> {
    if !present(path)? {
        return Ok(None);
    }
    fs::read_to_string(path)
        .map(Some)
        .into_diagnostic()
        .wrap_err_with(|| format!("reading {}", path.display()))
}

pub(super) fn directory(path: &Path, create: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => {
            bail!("expected a directory (no symlinks) at {}", path.display());
        }
        Err(e) if e.kind() == ErrorKind::NotFound && create => match fs::create_dir(path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => directory(path, false),
            Err(e) => Err(miette!("cannot create {}: {e}", path.display())),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(miette!("cannot inspect {}: {e}", path.display())),
    }
}

/// Never truncate metadata. Re-read it just before replacement to catch
/// edits made by an editor while the resolver was busy.
pub(super) fn replace(path: &Path, old: Option<&str>, new: &str) -> Result<()> {
    write(path, old, new, false)
}

pub(super) fn write(path: &Path, old: Option<&str>, new: &str, notify: bool) -> Result<()> {
    if read(path)?.as_deref() != old {
        bail!(
            "{} was edited concurrently. Retry the command.",
            path.display()
        );
    }
    if !notify && old == Some(new) {
        return Ok(());
    }
    let mut tmp =
        NamedTempFile::new_in(path.parent().unwrap_or(Path::new("."))).into_diagnostic()?;
    tmp.write_all(new.as_bytes()).into_diagnostic()?;
    if old.is_some() {
        tmp.as_file()
            .set_permissions(fs::metadata(path).into_diagnostic()?.permissions())
            .into_diagnostic()?;
    }
    tmp.as_file().sync_all().into_diagnostic()?;
    if old.is_some() {
        tmp.persist(path).into_diagnostic()?;
    } else {
        tmp.persist_noclobber(path).into_diagnostic()?;
    }
    Ok(())
}

pub(super) fn guard(root: &Path) -> Result<File> {
    let state = root.join(".u");
    directory(&state, true)?;
    let path = state.join("manager.lock");
    let file = match File::create_new(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            // A different process can win the race to create the file.
            // Both contenders must consult the same advisory lock.
            present(&path)?;
            File::options()
                .read(true)
                .write(true)
                .open(&path)
                .into_diagnostic()?
        }
        Err(e) => return Err(e).into_diagnostic(),
    };
    file.try_lock().map_err(|e| {
        miette!(
            "another package command may be active in {}: {e}",
            root.display()
        )
    })?;
    Ok(file)
}

/// Both paths are canonical. Store relative paths with portable separators.
pub(super) fn relative(root: &Path, path: &Path) -> Result<String> {
    let common = root
        .components()
        .zip(path.components())
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        bail!("dependency and project must be on the same volume");
    }
    let mut parts = vec![".."; root.components().count() - common];
    for component in path.components().skip(common) {
        let name = component
            .as_os_str()
            .to_str()
            .ok_or_else(|| miette!("package paths must be UTF-8"))?;
        if name.contains('\\') {
            bail!("backslashes in package directory names are not portable");
        }
        parts.push(name);
    }
    Ok(if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    })
}
