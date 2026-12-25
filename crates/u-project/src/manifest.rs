use crate::package::{Dependency, Lock, Locked, Manifest};
use crate::{Overlays, Problem, canonical, read};
use std::fs;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub name: String,
    pub version: Option<String>,
    /// Direct dependencies. Each can import its own dependencies.
    pub dependencies: BTreeMap<String, PathBuf>,
}

pub fn valid_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

pub fn project_from(start: &Path) -> Result<Option<Project>, Problem> {
    Packages::default().project(&canonical(start), &Overlays::default())
}

#[derive(Default)]
pub(crate) struct Packages {
    projects: HashMap<PathBuf, Project>,
    stack: Vec<PathBuf>,
    locks: HashMap<PathBuf, Lock>,
}
impl Packages {
    pub(crate) fn project(
        &mut self,
        start: &Path,
        overlays: &Overlays,
    ) -> Result<Option<Project>, Problem> {
        let dir = if start.is_dir() {
            start
        } else {
            start.parent().unwrap_or(start)
        };
        for root in dir.ancestors() {
            let manifest = root.join("u.toml");
            if overlays.contains_key(&manifest)
                || manifest
                    .try_exists()
                    .map_err(|e| Problem::at(&manifest, e.to_string()))?
            {
                let result = self.load(root, overlays).map(Some);
                // On error, leave the cache usable for other workspace roots.
                self.stack.clear();
                if result.is_err()
                    && read(&manifest, overlays)
                        .is_ok_and(|text| crate::package::virtual_workspace(&text).is_some())
                {
                    // A virtual root groups independent packages. A standalone
                    // script alongside them has no implicit dependencies.
                    return Ok(None);
                }
                return result;
            }
        }
        Ok(None)
    }

    fn load(&mut self, root: &Path, overlays: &Overlays) -> Result<Project, Problem> {
        if let Some(package) = self.projects.get(root) {
            return Ok(package.clone());
        }
        let path = root.join("u.toml");
        if self.stack.len() >= 128 {
            return Err(Problem::at(&path, "package nesting exceeds 128 levels"));
        }
        if self.stack.iter().any(|p| p == root) {
            let chain = self
                .stack
                .iter()
                .map(|p| p.display().to_string())
                .chain([root.display().to_string()])
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(Problem::at(
                &path,
                format!("cyclic path dependency: {chain}"),
            ));
        }
        let source = read(&path, overlays)?;
        let manifest = Manifest::parse(&path, &source)?;
        // The importing project owns the lock, including for transitive
        // dependencies of a local path package or an installed archive.
        let owner = self.stack.first().map(PathBuf::as_path).unwrap_or(root);
        let owner = installed_owner(owner).unwrap_or(owner).to_owned();
        let requirements = manifest.requirements(self.stack.is_empty() && root == owner);
        self.stack.push(root.to_path_buf());
        let mut dependencies = BTreeMap::new();
        for (alias, spec) in requirements {
            let (dependency, pinned) = if let Some(local) = &spec.path {
                if installed_owner(root).is_some() {
                    return Err(Problem::at(
                        &path,
                        "installed packages cannot depend on local paths",
                    ));
                }
                (canonical(&root.join(local)), None)
            } else {
                let locked = self.locked(&owner, &path, &alias, &spec, overlays)?;
                let dir = owner
                    .join(".u/packages")
                    .join(locked.source.checksum().unwrap());
                if !real_directory(&owner.join(".u"))
                    || !real_directory(&owner.join(".u/packages"))
                    || !real_directory(&dir)
                    || !real_directory(&dir.join("src"))
                    || !fs::symlink_metadata(dir.join("u.toml")).is_ok_and(|m| m.is_file())
                {
                    return Err(Problem::at(
                        &path,
                        format!(
                            "dependency {alias:?} is not installed. Run `ulang sync` in {}",
                            owner.display()
                        ),
                    ));
                }
                (dir, Some(locked))
            };
            let src = dependency.join("src");
            if !src.is_dir() && !overlays.keys().any(|p| p.starts_with(&src)) {
                return Err(Problem::at(
                    &path,
                    format!(
                        "dependency {alias:?} is missing its source directory {}",
                        src.display()
                    ),
                ));
            }
            let loaded = self.load(&dependency, overlays)?;
            if let Some(locked) = pinned {
                if locked.name != loaded.name
                    || locked.version.as_deref()
                        != Some(loaded.version.as_deref().unwrap_or("0.0.0"))
                {
                    return Err(Problem::at(
                        &path,
                        format!("installed {alias:?} does not match u.lock. Run `ulang sync`"),
                    ));
                }
            } else if spec
                .package
                .as_ref()
                .is_some_and(|name| name != &loaded.name)
                || !spec.matches(loaded.version.as_deref())
            {
                return Err(Problem::at(
                    &path,
                    format!(
                        "path dependency {alias:?} does not match its required package name or version"
                    ),
                ));
            }
            dependencies.insert(alias, src);
        }
        self.stack.pop();
        let project = Project {
            root: root.to_owned(),
            name: manifest.package.name,
            version: manifest.package.version,
            dependencies,
        };
        self.projects.insert(root.to_owned(), project.clone());
        Ok(project)
    }

    fn locked(
        &mut self,
        owner: &Path,
        manifest: &Path,
        alias: &str,
        dep: &Dependency,
        overlays: &Overlays,
    ) -> Result<Locked, Problem> {
        let path = owner.join("u.lock");
        if !self.locks.contains_key(owner) {
            let text = read(&path, overlays).map_err(|_| {
                Problem::at(
                    manifest,
                    format!(
                        "dependency {alias:?} needs a lockfile. Run `ulang sync` in {}",
                        owner.display()
                    ),
                )
            })?;
            self.locks
                .insert(owner.to_owned(), Lock::parse(&path, &text)?);
        }
        self.locks[owner].find(alias, dep).cloned().ok_or_else(|| {
            Problem::at(
                manifest,
                format!("u.lock does not satisfy dependency {alias:?}. Run `ulang sync`"),
            )
        })
    }
}

fn installed_owner(root: &Path) -> Option<&Path> {
    let packages = root.parent()?;
    if !packages.ends_with(".u/packages") {
        return None;
    }
    packages.parent()?.parent()
}

fn real_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}
