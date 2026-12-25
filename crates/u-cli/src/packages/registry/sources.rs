//! A shared allowlist for both the author and consumer of a package.
use super::{directory, read_file};
use miette::{IntoDiagnostic, Result, bail, miette};
use semver::Version;
use serde::{
    Deserializer,
    de::{Error, MapAccess, Visitor},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt, fs,
    path::Path,
};

pub(super) type Files = BTreeMap<String, String>;
const MAX_FILES: usize = 4096;
const MAX_FILE: usize = 16 * 1024 * 1024;
const MAX_TOTAL: usize = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_PATH: usize = 512;
const BOUNDARIES: [&str; 3] = ["pyvenv.cfg", "CACHEDIR.TAG", "u.toml"];

// Enforce the file count during decoding. A small JSON object can otherwise
// cause a very large number of allocations before we get to validation.
pub(super) fn decode<'de, D: Deserializer<'de>>(reader: D) -> Result<Files, D::Error> {
    struct Entries;
    impl<'de> Visitor<'de> for Entries {
        type Value = Files;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map of package file names to UTF-8 contents")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Files, M::Error> {
            let mut files = Files::new();
            let mut total = 0;
            while let Some(path) = map.next_key::<String>()? {
                if files.len() >= MAX_FILES || path.len() > MAX_PATH {
                    return Err(M::Error::custom("archive exceeds file count or path limit"));
                }
                if files.contains_key(&path) {
                    return Err(M::Error::custom("duplicate file in U archive"));
                }
                let text = map.next_value::<String>()?;
                total += text.len();
                if text.len() > MAX_FILE || total > MAX_TOTAL {
                    return Err(M::Error::custom("archive exceeds U package size limit"));
                }
                files.insert(path, text);
            }
            Ok(files)
        }
    }
    reader.deserialize_map(Entries)
}

// Prevent aliases on case-insensitive filesystems, drive names, UNC paths,
// alternate data streams and special device files on Windows.
fn portable(component: &str) -> bool {
    if component.is_empty()
        || component.len() > 255
        || component.starts_with(['.', ' '])
        || component.ends_with(['.', ' '])
        || !component
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._- ".contains(&c))
    {
        return false;
    }
    let stem = component
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_lowercase();
    !matches!(stem.as_str(), "con" | "nul" | "aux" | "prn")
        && !matches!(
            stem.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
}

pub(super) fn check_name(name: &str) -> Result<()> {
    if !u_project::valid_name(name) || !portable(name) {
        bail!("invalid or nonportable U package name {name:?}");
    }
    Ok(())
}

fn document(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let (base, ext) = lower.split_once('.').unwrap_or((&lower, ""));
    matches!(
        base,
        "readme" | "license" | "licence" | "license-mit" | "license-apache" | "copying" | "notice"
    ) && matches!(ext, "" | "md" | "rst" | "txt")
}

fn source(name: &str) -> bool {
    name == "py.typed" || matches!(name.rsplit_once('.'), Some((_, "u" | "ui" | "py" | "pyi")))
}

fn skipped(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "__pycache__" | "node_modules" | "venv" | "target" | "dist" | "build"
        )
}

fn allowed(path: &str) -> bool {
    if path.len() > MAX_PATH
        || path.split('/').count() > MAX_DEPTH
        || !path.split('/').all(portable)
    {
        return false;
    }
    match path.rsplit_once('/') {
        None => path == "u.toml" || document(path),
        Some((parent, name)) => {
            path.starts_with("src/") && source(name) && !parent.split('/').any(skipped)
        }
    }
}

pub(super) fn validate(files: &Files, require_version: bool) -> Result<(String, Version)> {
    let mut prefixes = HashMap::new();
    let mut has_u = false;
    for (name, source) in files {
        if !allowed(name) {
            bail!("unsafe or unsupported U package path {name:?}");
        }
        if source.contains('\0') {
            bail!("binary content in U package file {name:?}");
        }
        // Distinct leaf paths can still spell a parent directory differently,
        // or one can use another file as a directory.
        for end in name.match_indices('/').map(|(i, _)| i).chain([name.len()]) {
            let prefix = &name[..end];
            let entry = (prefix, end == name.len());
            if let Some(previous) = prefixes.insert(prefix.to_ascii_lowercase(), entry)
                && previous != entry
            {
                bail!("colliding U package paths {:?} and {prefix:?}", previous.0);
            }
        }
        has_u |= name.ends_with(".u") || name.ends_with(".ui");
    }
    if !has_u {
        bail!("expected at least one .u or .ui file under src/");
    }
    let text = files
        .get("u.toml")
        .ok_or_else(|| miette!("missing u.toml in U package"))?;
    let manifest = u_project::package::Manifest::parse(Path::new("u.toml"), text)
        .map_err(|e| miette!("{}", e.message))?;
    let u_project::package::Package { name, version, .. } = manifest.package;
    check_name(&name)?;
    let version = match version {
        Some(s) if s.len() > 250 => {
            bail!("U package version exceeds filename limit");
        }
        Some(s) => Version::parse(&s).map_err(|e| miette!("invalid package version {s:?}: {e}"))?,
        None if require_version => {
            bail!("set [package].version in u.toml before packaging {name}");
        }
        None => Version::new(0, 0, 0),
    };
    Ok((name, version))
}

#[derive(Default)]
struct Collector {
    files: Files,
    total: usize,
}

impl Collector {
    fn add(&mut self, name: String, read: impl FnOnce(usize) -> Result<Vec<u8>>) -> Result<()> {
        if !allowed(&name) {
            bail!("unsafe or unsupported U package path {name:?}");
        }
        if self.files.len() >= MAX_FILES {
            bail!("U package exceeds {MAX_FILES} files");
        }
        let limit = MAX_FILE.min(MAX_TOTAL - self.total);
        let bytes = read(limit)?;
        if bytes.len() > limit {
            bail!("file exceeds package size limit: {name:?}");
        }
        self.total += bytes.len();
        let text =
            String::from_utf8(bytes).map_err(|_| miette!("expected UTF-8 text in {name:?}"))?;
        self.files.insert(name, text);
        Ok(())
    }

    fn add_file(&mut self, name: String, path: &Path) -> Result<()> {
        self.add(name, |limit| read_file(path, limit, true))
    }

    fn walk(&mut self, dir: &Path, prefix: &str, depth: usize, installed: bool) -> Result<()> {
        if !directory(dir)? {
            bail!("missing U source directory {}", dir.display());
        }
        if depth >= MAX_DEPTH || prefix.len() >= MAX_PATH {
            bail!("U package directory exceeds path limit: {}", dir.display());
        }
        for marker in BOUNDARIES {
            match fs::symlink_metadata(dir.join(marker)) {
                Ok(_) if installed => {
                    bail!("unexpected file in installed package: {prefix}/{marker}");
                }
                Ok(_) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => {
                    bail!("{}: {e}", dir.display());
                }
            }
        }
        for item in fs::read_dir(dir).into_diagnostic()? {
            let item = item.into_diagnostic()?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| miette!("non-UTF-8 path under {}", dir.display()))?;
            if skipped(&name) {
                if installed {
                    if name != "__pycache__" || !item.file_type().into_diagnostic()?.is_dir() {
                        bail!("unexpected path in installed package: {prefix}/{name}");
                    }
                    check_python_cache(&item.path())?;
                }
                continue;
            }
            let kind = item.file_type().into_diagnostic()?;
            if kind.is_symlink() {
                bail!("refusing to package symlink {}", item.path().display());
            }
            if kind.is_dir() {
                self.walk(
                    &item.path(),
                    &format!("{prefix}/{name}"),
                    depth + 1,
                    installed,
                )?;
            } else if source(&name) {
                self.add_file(format!("{prefix}/{name}"), &item.path())?;
            } else if installed {
                bail!("unexpected file in installed package: {prefix}/{name}");
            }
        }
        Ok(())
    }
}

// Importing a companion Python module can create bytecode next to it.
fn check_python_cache(dir: &Path) -> Result<()> {
    for item in fs::read_dir(dir).into_diagnostic()? {
        let item = item.into_diagnostic()?;
        if !item.file_type().into_diagnostic()?.is_file()
            || item.path().extension().is_none_or(|ext| ext != "pyc")
        {
            bail!(
                "unexpected path in Python bytecode cache: {}",
                item.path().display()
            );
        }
    }
    Ok(())
}

pub(super) fn collect(root: &Path, installed: bool) -> Result<Files> {
    if !directory(root)? {
        bail!("missing U package directory {}", root.display());
    }
    let mut collector = Collector::default();
    collector.add_file("u.toml".to_owned(), &root.join("u.toml"))?;
    for item in fs::read_dir(root).into_diagnostic()? {
        let item = item.into_diagnostic()?;
        let name = item.file_name();
        if let Some(name) = name.to_str()
            && document(name)
        {
            let name = name.to_owned();
            collector.add_file(name, &item.path())?;
        } else if installed && name != "u.toml" && name != "src" {
            bail!(
                "unexpected path in installed package: {}",
                item.path().display()
            );
        }
    }
    collector.walk(&root.join("src"), "src", 1, installed)?;
    Ok(collector.files)
}

/// Filter Git tree entries before asking Git for any blob contents. The
/// second field indicates an ordinary file, excluding symlinks and gitlinks.
pub(super) fn collect_git<'a>(
    entries: impl Iterator<Item = (&'a str, bool)> + Clone,
    mut read: impl FnMut(&str, usize) -> Result<Vec<u8>>,
) -> Result<Files> {
    let boundaries: HashSet<&str> = entries
        .clone()
        .filter_map(|(path, _)| path.rsplit_once('/'))
        .filter_map(|(dir, name)| BOUNDARIES.contains(&name).then_some(dir))
        .collect();
    let mut collector = Collector::default();
    for (path, regular) in entries {
        if let Some(leaf) = path.strip_prefix("src/") {
            if leaf.split('/').any(skipped)
                || path
                    .match_indices('/')
                    .any(|(i, _)| boundaries.contains(&path[..i]))
            {
                continue;
            }
            if regular && !source(leaf.rsplit('/').next().unwrap()) {
                continue;
            }
        } else if path != "u.toml" && !document(path) {
            continue;
        }
        if !regular {
            bail!("refusing to package symlink or submodule {path:?}");
        }
        collector.add(path.to_owned(), |limit| read(path, limit))?;
    }
    Ok(collector.files)
}
