//! A small index over the same immutable archives used for registry
//! releases. A URL and full commit identify an archive. A branch or tag
//! is a last-seen hint for offline resolution, never an online pin.
use super::{Archive, digest, entry, files, load, location, objects};
use miette::{Result, bail, miette};
use std::path::PathBuf;

fn directory(url: &str, create: bool) -> Result<Option<PathBuf>> {
    let base = location()?;
    let indices = base.join("git-v1");
    let dir = indices.join(digest(url.as_bytes()));
    Ok((files::directory(&base, false)?
        && files::directory(&indices, create)?
        && files::directory(&dir, create)?)
    .then_some(dir))
}

fn full_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn pointer(reference: &str) -> String {
    format!("ref-{}", digest(reference.as_bytes()))
}

pub(crate) fn lookup(
    url: &str,
    reference: &str,
    offline: bool,
) -> Result<Option<(String, Archive)>> {
    let full = full_id(reference);
    if !full && !offline {
        return Ok(None);
    }
    let Some(dir) = directory(url, false)? else {
        return Ok(None);
    };
    let commit = if full {
        reference.to_ascii_lowercase()
    } else {
        let Some(id) = files::read(&dir.join(pointer(reference)))? else {
            return Ok(None);
        };
        if !full_id(&id)
            || (reference.bytes().all(|b| b.is_ascii_hexdigit())
                && !id.starts_with(&reference.to_ascii_lowercase()))
        {
            bail!("invalid commit in the shared Git package cache");
        }
        id
    };
    let Some(hash) = entry(&dir.join(&commit))? else {
        return Ok(None);
    };
    Ok(load(&objects()?, &hash)?.map(|data| (commit, data)))
}

pub(crate) fn remember(url: &str, reference: &str, commit: &str, data: &Archive) -> Result<()> {
    if !full_id(commit) {
        bail!("invalid Git commit");
    }
    let dir = directory(url, true)?
        .ok_or_else(|| miette!("Git package cache disappeared during installation"))?;
    let path = dir.join(commit);
    if let Some(hash) = entry(&path)? {
        if hash != data.sha256 {
            bail!("immutable Git commit {commit} has different content than the cached archive");
        }
    } else if let Err(error) = files::replace(&path, None, &data.sha256)
        && entry(&path)?.as_deref() != Some(&data.sha256)
    {
        return Err(error);
    }
    if !reference.eq_ignore_ascii_case(commit) {
        let path = dir.join(pointer(reference));
        let old = files::read(&path)?;
        if let Err(error) = files::replace(&path, old.as_deref(), commit)
            && files::read(&path)?.as_deref() != Some(commit)
        {
            return Err(error);
        }
    }
    Ok(())
}
