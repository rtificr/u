use crate::{Overlays, Problem, canonical, read};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    package: Package,
    #[serde(default)]
    dependencies: BTreeMap<String, Dependency>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: String,
    version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub name: String,
    /// Direct path dependencies. Each can import its own dependencies.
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
        let manifest: Manifest = toml::from_str(&source).map_err(|error| Problem {
            path: path.clone(),
            span: error.span().unwrap_or(0..0),
            message: format!("invalid u.toml: {}", error.message()),
        })?;
        if !valid_name(&manifest.package.name) {
            return Err(Problem::at(
                &path,
                "package names must begin with a lowercase letter and contain only lowercase letters, digits, hyphens or underscores",
            ));
        }
        if let Some(v) = manifest.package.version
            && let Err(e) = semver::Version::parse(&v)
        {
            return Err(Problem::at(
                &path,
                format!("invalid package version {v:?}: {e}"),
            ));
        }
        self.stack.push(root.to_path_buf());
        let mut dependencies = BTreeMap::new();
        for (alias, dependency) in manifest.dependencies {
            if !valid_name(&alias) || dependency.path.as_os_str().is_empty() {
                return Err(Problem::at(
                    &path,
                    format!("invalid dependency name or empty path for {alias:?}"),
                ));
            }
            let dependency = canonical(&root.join(dependency.path));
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
            self.load(&dependency, overlays)?;
            dependencies.insert(alias, src);
        }
        self.stack.pop();
        let project = Project {
            root: root.to_owned(),
            name: manifest.package.name,
            dependencies,
        };
        self.projects.insert(root.to_owned(), project.clone());
        Ok(project)
    }
}
