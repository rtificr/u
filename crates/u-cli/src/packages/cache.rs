//! User-wide immutable archive store. A lock pins the bytes, never the
//! location of the cache. Cached metadata cannot select a different digest.
pub(super) mod git;

use super::{
    files,
    registry::{self, Archive},
};
use crate::output;
use miette::{IntoDiagnostic, Result, bail, miette};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn location() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("ULANG_CACHE_DIR").filter(|s| !s.is_empty()) {
        return std::path::absolute(dir).into_diagnostic();
    }
    let parent = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            #[cfg(windows)]
            {
                env::var_os("LOCALAPPDATA").map(PathBuf::from)
            }
            #[cfg(not(windows))]
            {
                env::var_os("HOME").map(|p| {
                    PathBuf::from(p).join(if cfg!(target_os = "macos") {
                        "Library/Caches"
                    } else {
                        ".cache"
                    })
                })
            }
        })
        .ok_or_else(|| miette!("set ULANG_CACHE_DIR to a writable personal cache directory"))?;
    Ok(parent.join("ulang"))
}

pub(super) fn archive(dir: &Path, hash: &str) -> PathBuf {
    dir.join(format!("{hash}.upkg"))
}

pub(super) fn objects() -> Result<PathBuf> {
    let directory = location()?;
    files::directory(&directory, false)?;
    Ok(directory.join("archives-v1"))
}

pub(super) fn load(dir: &Path, hash: &str) -> Result<Option<Archive>> {
    let path = archive(dir, hash);
    if !files::directory(dir, false)? || !files::present(&path)? {
        return Ok(None);
    }
    let data = registry::load(&path)?;
    if data.sha256 != hash {
        bail!(
            "checksum mismatch in {}. The cached archive was modified.",
            path.display()
        );
    }
    Ok(Some(data))
}

/// Publication uses no-clobber rename. Two projects can fill the same
/// cache entry concurrently if and only if their archives are identical.
pub(super) fn store(dir: &Path, data: &Archive) -> Result<()> {
    let path = archive(dir, &data.sha256);
    if files::directory(dir, false)? && files::present(&path)? {
        // The caller already verified an archive. Compare the stored bytes
        // directly instead of parsing, encoding and hashing a second copy.
        use std::io::Read;
        let mut file = fs::File::open(&path).into_diagnostic()?;
        let mut buf = [0; 16384];
        if file.metadata().into_diagnostic()?.len() != data.bytes.len() as u64 {
            bail!("checksum mismatch in {}", path.display());
        }
        for chunk in data.bytes.chunks(buf.len()) {
            let bytes = &mut buf[..chunk.len()];
            file.read_exact(bytes).into_diagnostic()?;
            if bytes != chunk {
                bail!("checksum mismatch in {}", path.display());
            }
        }
        return Ok(());
    }
    if let Err(e) = data.write(&path)
        && load(dir, &data.sha256)?.is_none()
    {
        return Err(e);
    }
    Ok(())
}

pub(super) fn project_install(root: &Path, hash: &str, create: bool) -> Result<Option<PathBuf>> {
    let state = root.join(".u");
    let packages = state.join("packages");
    if !files::directory(&state, create)? || !files::directory(&packages, create)? {
        return Ok(None);
    }
    let path = packages.join(hash);
    if files::directory(&path, false)? || create {
        Ok(Some(path))
    } else {
        Ok(None)
    }
}

pub(super) fn installed(root: &Path, hash: &str) -> Result<Option<Archive>> {
    let Some(path) = project_install(root, hash, false)? else {
        return Ok(None);
    };
    let a = registry::snapshot(&path)?;
    if a.sha256 != hash {
        bail!(
            "installed source checksum mismatch at {}. Move the modified directory aside and run `ulang sync`.",
            path.display()
        );
    }
    Ok(Some(a))
}

pub(super) fn manage(args: Vec<OsString>) -> Result<ExitCode> {
    let action = match args.as_slice() {
        [] => "dir",
        [arg] => arg.to_str().unwrap_or(""),
        _ => "",
    };
    if matches!(action, "--help" | "-h") {
        output::line(
            "Inspect the shared U source cache. Set ULANG_CACHE_DIR to override its location.\n\nUsage: ulang cache --native [dir|list|size|verify]",
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    if action == "dir" {
        output::line(location()?.display())?;
        return Ok(ExitCode::SUCCESS);
    }
    if !matches!(action, "list" | "size" | "verify") {
        bail!("usage: ulang cache --native [dir|list|size|verify]");
    }
    let dir = objects()?;
    let mut bytes = 0;
    let mut count = 0;
    if files::directory(&dir, false)? {
        let mut paths = fs::read_dir(&dir)
            .into_diagnostic()?
            .map(|p| p.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()
            .into_diagnostic()?;
        paths.sort();
        for path in paths {
            if path.extension().is_none_or(|e| e != "upkg") {
                continue;
            }
            if !files::present(&path)? {
                continue;
            }
            count += 1;
            bytes += fs::metadata(&path).into_diagnostic()?.len();
            if action != "size" {
                let a = registry::load(&path)?;
                if archive(&dir, &a.sha256) != path {
                    bail!("invalid checksum for cached archive {}", path.display());
                }
                if action == "list" {
                    output::line(format_args!("{} {} {}", a.name, a.version, a.sha256))?;
                }
            }
        }
    }
    if action != "list" {
        output::line(format_args!("{count} U archives, {bytes} bytes"))?;
    }
    Ok(ExitCode::SUCCESS)
}

/// Sibling projects can refer to the same source with different paths.
/// Resolve symlinks before interpreting '..'. When a source is offline,
/// resolve the nearest existing ancestor and retain the missing suffix.
pub(super) fn source_identity(directory: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(directory).into_diagnostic()?;
    for ancestor in absolute.ancestors() {
        match ancestor.canonicalize() {
            Ok(mut path) => {
                let suffix = absolute.strip_prefix(ancestor).unwrap();
                if !suffix.as_os_str().is_empty() {
                    path.push(suffix);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).into_diagnostic(),
        }
    }
    Ok(absolute)
}

/// The discovery index is per registry. Never use a cached version from a
/// different registry when a project has no trusted content pin yet.
fn index(directory: &Path, name: &str, create: bool) -> Result<Option<PathBuf>> {
    let base = location()?;
    let indices = base.join("index-v1");
    if !files::directory(&base, false)? || !files::directory(&indices, create)? {
        return Ok(None);
    }
    let absolute = source_identity(directory)?;
    let mut key = absolute.as_os_str().as_encoded_bytes().to_vec();
    key.push(0);
    key.extend_from_slice(name.as_bytes());
    let namespace = indices.join(digest(&key));
    Ok(files::directory(&namespace, create)?.then_some(namespace))
}

fn entry(file: &Path) -> Result<Option<String>> {
    let Some(hash) = files::read(file)? else {
        return Ok(None);
    };
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        bail!(
            "invalid checksum in cached package index {}",
            file.display()
        );
    }
    Ok(Some(hash))
}

pub(super) fn versions(
    directory: &Path,
    name: &str,
    offline: bool,
) -> Result<Vec<semver::Version>> {
    let mut versions = registry::versions(directory, name)?;
    if offline && let Some(dir) = index(directory, name, false)? {
        for item in fs::read_dir(&dir).into_diagnostic()? {
            let path = item.into_diagnostic()?.path();
            let Some(version) = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| semver::Version::parse(s).ok())
            else {
                continue;
            };
            if let Some(hash) = entry(&path)?
                && files::present(&archive(&objects()?, &hash))?
            {
                versions.push(version);
            }
        }
        versions.sort();
        versions.dedup();
    }
    Ok(versions)
}

pub(super) fn cached_release(
    directory: &Path,
    name: &str,
    version: &semver::Version,
) -> Result<Option<Archive>> {
    let Some(dir) = index(directory, name, false)? else {
        return Ok(None);
    };
    let Some(id) = entry(&dir.join(version.to_string()))? else {
        return Ok(None);
    };
    load(&objects()?, &id)
}

pub(super) fn remember(directory: &Path, data: &Archive) -> Result<()> {
    let dir = index(directory, &data.name, true)?
        .ok_or_else(|| miette!("package cache disappeared during installation"))?;
    let path = dir.join(data.version.to_string());
    let prior = entry(&path)?;
    if let Some(hash) = prior {
        if hash != data.sha256 {
            bail!(
                "immutable registry version {} {} has different content than the cached release",
                data.name,
                data.version
            );
        }
    } else if let Err(e) = files::replace(&path, None, &data.sha256)
        && entry(&path)?.as_deref() != Some(&data.sha256)
    {
        return Err(e);
    }
    Ok(())
}
