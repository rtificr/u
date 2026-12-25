//! Warm-start validation for normal execution. Full sync, --locked,
//! --frozen, doctor, build and publish still check the exact archive bytes.
//! This local optimization is never used as a source of package identities.
use super::{cache, files};
use miette::{IntoDiagnostic, Result, bail};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use u_project::package::Lock;

fn stat_dir(dir: &Path, depth: usize, remaining: &mut usize, hash: &mut Sha256) -> Result<()> {
    if depth > 32 {
        bail!("unexpected directory depth in {}", dir.display());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).into_diagnostic()? {
        if *remaining == 0 {
            bail!("unexpected number of files in {}", dir.display());
        }
        *remaining -= 1;
        entries.push(entry.into_diagnostic()?.path());
    }
    entries.sort_unstable();
    for path in entries {
        let metadata = fs::symlink_metadata(&path).into_diagnostic()?;
        let name = path.file_name().unwrap();
        if metadata.is_dir() && name == "__pycache__" {
            continue;
        }
        hash.update(name.as_encoded_bytes());
        hash.update([0]);
        if metadata.is_dir() {
            hash.update(b"D");
            stat_dir(&path, depth + 1, remaining, hash)?;
        } else if metadata.is_file() {
            hash.update(b"F");
            hash.update(metadata.len().to_le_bytes());
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                // ctime catches an in-place rewrite with a restored mtime.
                hash.update(metadata.dev().to_le_bytes());
                hash.update(metadata.ino().to_le_bytes());
                hash.update(metadata.ctime().to_le_bytes());
                hash.update(metadata.ctime_nsec().to_le_bytes());
            }
            let when = metadata
                .modified()
                .into_diagnostic()?
                .duration_since(std::time::UNIX_EPOCH)
                .into_diagnostic()?;
            hash.update(when.as_nanos().to_le_bytes());
        } else {
            bail!("unexpected link or special file in {}", path.display());
        }
    }
    hash.update([0]);
    Ok(())
}

fn signature(root: &Path, lock: &Lock, text: &str) -> Result<Option<String>> {
    let mut hash = Sha256::new();
    hash.update(text.as_bytes());
    hash.update([0]);
    let mut any = false;
    for package in &lock.package {
        if let Some(id) = package.source.checksum() {
            let Some(path) = cache::project_install(root, id, false)? else {
                return Ok(None);
            };
            hash.update(id.as_bytes());
            stat_dir(&path, 0, &mut 16384, &mut hash)?;
            any = true;
        }
    }
    Ok(any.then(|| format!("{:x}\n", hash.finalize())))
}

pub(super) fn matches(root: &Path, lock: &Lock, text: &str) -> Result<bool> {
    if lock.package.iter().all(|p| p.source.checksum().is_none()) {
        return Ok(true);
    }
    let state = root.join(".u");
    if !files::directory(&state, false)? {
        return Ok(false);
    }
    let Some(saved) = files::read(&state.join("verified-v1"))? else {
        return Ok(false);
    };
    Ok(signature(root, lock, text)?.as_deref() == Some(saved.as_str()))
}

pub(super) fn record(root: &Path, lock: &Lock, text: &str) -> Result<()> {
    if let Some(value) = signature(root, lock, text)? {
        let path = root.join(".u/verified-v1");
        let old = files::read(&path)?;
        files::replace(&path, old.as_deref(), &value)?;
    }
    Ok(())
}
