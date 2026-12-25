//! Portable U source packages and a directory-backed registry. A registry
//! version is immutable. The lock records the hash of the exact archive.
mod sources;
#[cfg(test)]
mod tests;

use miette::{IntoDiagnostic, Result, WrapErr, bail, miette};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sources::Files;
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const MAX_ARCHIVE: usize = 64 * 1024 * 1024;
const FORMAT: u8 = 1;

#[derive(Debug)]
pub(super) struct Archive {
    pub(super) name: String,
    pub(super) version: Version,
    pub(super) sha256: String,
    pub(super) bytes: Vec<u8>,
}

// Keep this wire order and the sorted file map stable. Only file names and
// their UTF-8 contents participate in the digest. No mtimes or host paths.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    format: u8,
    files_sha256: String,
    #[serde(deserialize_with = "sources::decode")]
    files: Files,
}

fn files_digest(files: &Files) -> Result<String> {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, files).into_diagnostic()?;
    Ok(format!("{:x}", hash.finalize()))
}

fn create(files: Files, require_version: bool) -> Result<Archive> {
    let (name, version) = sources::validate(&files, require_version)?;
    let bundle = Bundle {
        format: FORMAT,
        files_sha256: files_digest(&files)?,
        files,
    };
    let bytes = serde_json::to_vec(&bundle).into_diagnostic()?;
    if bytes.len() > MAX_ARCHIVE {
        bail!("encoded U archive exceeds 64 MiB");
    }
    Ok(Archive::new(name, version, bytes))
}

pub(super) fn pack(root: &Path) -> Result<Archive> {
    let mut files = sources::collect(root, false)?;
    let text = files.get_mut("u.toml").unwrap();
    let manifest =
        u_project::package::Manifest::parse(&root.join("u.toml"), text).into_diagnostic()?;
    // Development requirements may refer to unpublished paths, and only
    // participate when this project is the root of a dependency graph.
    if !manifest.dev_dependencies.is_empty() {
        let mut doc = text.parse::<toml_edit::DocumentMut>().into_diagnostic()?;
        doc.remove("dev-dependencies");
        *text = doc.to_string();
    }
    create(files, true)
}

/// Installed Git packages can omit their release version.
pub(super) fn snapshot(root: &Path) -> Result<Archive> {
    create(sources::collect(root, true)?, false)
}

/// A Git tree can be read without writing paths from the repository to disk.
pub(super) fn git_snapshot<'a>(
    entries: impl Iterator<Item = (&'a str, bool)> + Clone,
    read: impl FnMut(&str, usize) -> Result<Vec<u8>>,
) -> Result<Archive> {
    create(sources::collect_git(entries, read)?, false)
}

fn decode(bytes: &[u8]) -> Result<Bundle> {
    if bytes.len() > MAX_ARCHIVE {
        bail!("U archive exceeds 64 MiB");
    }
    let bundle: Bundle = serde_json::from_slice(bytes)
        .into_diagnostic()
        .wrap_err("invalid U archive")?;
    if bundle.format != FORMAT {
        bail!("unsupported U archive format {}", bundle.format);
    }
    if bundle.files_sha256 != files_digest(&bundle.files)? {
        bail!("U archive contents failed SHA-256 verification");
    }
    if serde_json::to_vec(&bundle).into_diagnostic()? != bytes {
        bail!("U archive is not in canonical form");
    }
    Ok(bundle)
}

pub(super) fn load(path: &Path) -> Result<Archive> {
    directory(parent(path))?;
    let bytes = read_file(path, MAX_ARCHIVE, false)?;
    let bundle = decode(&bytes).wrap_err_with(|| format!("cannot load {}", path.display()))?;
    let (name, version) = sources::validate(&bundle.files, false)?;
    Ok(Archive::new(name, version, bytes))
}

impl Archive {
    fn new(name: String, version: Version, bytes: Vec<u8>) -> Self {
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        Self {
            name,
            version,
            sha256,
            bytes,
        }
    }

    pub(super) fn checked_files(&self, require_version: bool) -> Result<Files> {
        if self.sha256 != format!("{:x}", Sha256::digest(&self.bytes)) {
            bail!("U archive changed after verification");
        }
        let files = decode(&self.bytes)?.files;
        let (name, version) = sources::validate(&files, require_version)?;
        if name != self.name || version != self.version {
            bail!("U archive manifest does not match the requested package");
        }
        Ok(files)
    }

    pub(super) fn manifest(&self) -> Result<String> {
        self.checked_files(false)?
            .remove("u.toml")
            .ok_or_else(|| miette!("missing u.toml in U package"))
    }

    pub(super) fn write(&self, path: &Path) -> Result<()> {
        self.checked_files(false)?;
        install_file(path, &self.bytes)
    }

    /// Validate the entire package before touching the destination. Extract
    /// under a private directory on the same filesystem, using only fresh
    /// files and directories. A failed write drops the entire staging tree.
    pub(super) fn extract(&self, destination: &Path) -> Result<()> {
        let files = self.checked_files(false)?;
        let base = parent(destination);
        ensure_directory(base)?;
        require_absent(destination)?;
        let mut staging = tempfile::Builder::new();
        staging.prefix(".u-extract-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            staging.permissions(fs::Permissions::from_mode(0o700));
        }
        let dir = staging.tempdir_in(base).into_diagnostic()?;
        for (name, source) in files {
            let path = dir.path().join(name);
            fs::create_dir_all(parent(&path)).into_diagnostic()?;
            fs::File::create_new(&path)
                .into_diagnostic()?
                .write_all(source.as_bytes())
                .into_diagnostic()?;
        }
        require_absent(destination)?;
        fs::rename(dir.path(), destination)
            .into_diagnostic()
            .wrap_err_with(|| format!("cannot install {}", destination.display()))?;
        let _ = dir.keep();
        Ok(())
    }
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn require_absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(miette!("{}: {e}", path.display())),
        Ok(_) => Err(miette!("refusing to overwrite {}", path.display())),
    }
}

/// A missing registry or package directory is an empty search. A symlink,
/// unreadable directory or unexpected file is always an error.
fn directory(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(miette!(
            "expected an ordinary directory at {}",
            path.display()
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(miette!("{}: {e}", path.display())),
    }
}

fn ensure_directory(path: &Path) -> Result<()> {
    if !directory(path)? {
        fs::create_dir_all(path).into_diagnostic()?;
        if !directory(path)? {
            bail!("directory disappeared: {}", path.display());
        }
    }
    Ok(())
}

fn read_file(path: &Path, limit: usize, source: bool) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).map_err(|e| miette!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        bail!("expected an ordinary file at {}", path.display());
    }
    #[cfg(unix)]
    if source && std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        bail!("refusing to package hard link {}", path.display());
    }
    #[cfg(not(unix))]
    let _ = source;
    if meta.len() > limit as u64 {
        bail!("file exceeds package size limit: {}", path.display());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    fs::File::open(path)
        .into_diagnostic()?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .into_diagnostic()?;
    if bytes.len() > limit {
        bail!("file exceeds package size limit: {}", path.display());
    }
    Ok(bytes)
}

fn install_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let base = parent(path);
    ensure_directory(base)?;
    require_absent(path)?;
    let mut staged = tempfile::NamedTempFile::new_in(base).into_diagnostic()?;
    staged.write_all(bytes).into_diagnostic()?;
    staged.as_file().sync_all().into_diagnostic()?;
    staged
        .persist_noclobber(path)
        .map_err(|e| miette!("cannot create {}: {}", path.display(), e.error))?;
    Ok(())
}

pub(super) fn file(registry: &Path, name: &str, version: &Version) -> PathBuf {
    registry.join(name).join(format!("{version}.upkg"))
}

pub(super) fn publish(registry: &Path, archive: &Archive) -> Result<PathBuf> {
    archive.checked_files(true)?;
    ensure_directory(registry)?;
    let path = file(registry, &archive.name, &archive.version);
    install_file(&path, &archive.bytes)?;
    Ok(path)
}

pub(super) fn versions(registry: &Path, name: &str) -> Result<Vec<Version>> {
    sources::check_name(name)?;
    let dir = registry.join(name);
    if !directory(registry)? || !directory(&dir)? {
        return Ok(vec![]);
    }
    let mut versions = Vec::new();
    for item in fs::read_dir(dir).into_diagnostic()? {
        let item = item.into_diagnostic()?;
        let path = item.path();
        if path.extension().is_none_or(|ext| ext != "upkg") {
            continue;
        }
        if !item.file_type().into_diagnostic()?.is_file() {
            bail!("invalid registry entry {}", path.display());
        }
        let version = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| Version::parse(s).ok())
            .ok_or_else(|| miette!("invalid registry version at {}", path.display()))?;
        versions.push(version);
    }
    versions.sort();
    Ok(versions)
}

pub(super) fn search(registry: &Path, query: &str) -> Result<Vec<(String, Version)>> {
    let mut matches = Vec::new();
    if !directory(registry)? {
        return Ok(matches);
    }
    let term = query.to_ascii_lowercase();
    for item in fs::read_dir(registry).into_diagnostic()? {
        let item = item.into_diagnostic()?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if u_project::valid_name(&name)
            && name.contains(&term)
            && !item.file_type().into_diagnostic()?.is_file()
        {
            for version in versions(registry, &name)? {
                matches.push((name.clone(), version));
            }
        }
    }
    matches.sort();
    Ok(matches)
}
