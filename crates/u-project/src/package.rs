//! Data shared by package commands, static analysis and the runtime.
//! Parsing a manifest never runs a program, accesses a registry or writes files.
use crate::{Problem, valid_name};
use semver::{Version, VersionReq};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Manifest {
    pub package: Package,
    pub workspace: Option<Workspace>,
    #[serde(default, deserialize_with = "dependencies")]
    pub dependencies: BTreeMap<String, Dependency>,
    #[serde(default, deserialize_with = "dependencies")]
    pub dev_dependencies: BTreeMap<String, Dependency>,
    #[serde(default)]
    pub python: Python,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Workspace {
    pub members: Vec<String>,
    pub exclude: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Virtual {
    workspace: Workspace,
}

pub fn virtual_workspace(source: &str) -> Option<Workspace> {
    toml::from_str::<Virtual>(source).ok().map(|v| v.workspace)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub license: Option<String>,
    pub repository: Option<String>,
    #[serde(default)]
    pub authors: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Python {
    pub auto_sync: Option<bool>,
    pub groups: Vec<String>,
    pub extras: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub package: Option<String>,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub git: Option<String>,
    pub branch: Option<String>,
    pub tag: Option<String>,
    pub rev: Option<String>,
}

fn dependencies<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<String, Dependency>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Spec {
        Short(String),
        Detailed(Dependency),
    }
    Ok(BTreeMap::<String, Spec>::deserialize(input)?
        .into_iter()
        .map(|(name, spec)| {
            let dep = match spec {
                Spec::Short(version) => Dependency {
                    version: Some(version),
                    ..Default::default()
                },
                Spec::Detailed(dep) => dep,
            };
            (name, dep)
        })
        .collect())
}

impl Manifest {
    pub fn parse(path: &Path, source: &str) -> Result<Self, Problem> {
        let manifest: Self = toml::from_str(source).map_err(|error| Problem {
            path: path.to_owned(),
            span: error.span().unwrap_or(0..0),
            message: if virtual_workspace(source).is_some() {
                "virtual workspace. Select a member with `ulang -p NAME` or run across members with `ulang --workspace`".to_owned()
            } else {
                format!("invalid u.toml: {}", error.message())
            },
        })?;
        if !valid_name(&manifest.package.name) {
            return Err(Problem::at(
                path,
                "package names must begin with a lowercase letter and contain only lowercase letters, digits, hyphens or underscores",
            ));
        }
        if let Some(v) = &manifest.package.version
            && let Err(e) = Version::parse(v)
        {
            return Err(Problem::at(
                path,
                format!("invalid package version {v:?}: {e}"),
            ));
        }
        for (alias, dep) in manifest
            .dependencies
            .iter()
            .chain(&manifest.dev_dependencies)
        {
            dep.validate(alias).map_err(|e| Problem::at(path, e))?;
        }
        if let Some(name) = manifest
            .dev_dependencies
            .keys()
            .find(|k| manifest.dependencies.contains_key(*k))
        {
            return Err(Problem::at(
                path,
                format!("{name:?} appears in both dependencies and dev-dependencies"),
            ));
        }
        for name in manifest.python.groups.iter().chain(&manifest.python.extras) {
            if name.is_empty()
                || name.starts_with('-')
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                return Err(Problem::at(
                    path,
                    format!("invalid Python group or extra {name:?}"),
                ));
            }
        }
        Ok(manifest)
    }

    /// Like Cargo, only the top-level project's development dependencies participate.
    pub fn requirements(&self, root: bool) -> BTreeMap<String, Dependency> {
        let mut dependencies = self.dependencies.clone();
        if root {
            dependencies.extend(self.dev_dependencies.clone());
        }
        dependencies
    }
}

impl Dependency {
    pub fn name<'a>(&'a self, alias: &'a str) -> &'a str {
        self.package.as_deref().unwrap_or(alias)
    }

    pub fn reference(&self) -> String {
        if let Some(branch) = &self.branch {
            format!("refs/heads/{branch}")
        } else if let Some(tag) = &self.tag {
            format!("refs/tags/{tag}")
        } else {
            self.rev.clone().unwrap_or_else(|| "HEAD".to_owned())
        }
    }

    pub fn matches(&self, version: Option<&str>) -> bool {
        self.version.as_ref().is_none_or(|req| {
            VersionReq::parse(req).is_ok_and(|r| {
                version
                    .and_then(|v| Version::parse(v).ok())
                    .is_some_and(|v| r.matches(&v))
            })
        })
    }

    pub fn validate(&self, alias: &str) -> Result<(), String> {
        let err = |msg: &str| format!("invalid dependency {alias:?}: {msg}");
        if !valid_name(alias) || !valid_name(self.name(alias)) {
            return Err(err("invalid dependency name"));
        }
        if self.path.as_ref().is_some_and(|p| p.as_os_str().is_empty())
            || self
                .git
                .as_ref()
                .is_some_and(|g| g.trim().is_empty() || g.chars().any(char::is_control))
        {
            return Err(err("empty path or Git source"));
        }
        if self.git.is_some() && self.path.is_some() {
            return Err(err("choose either git or path"));
        }
        if let Some(git) = &self.git
            && !Path::new(git).is_absolute()
            && !git.contains(':')
        {
            return Err(err(
                "use an absolute Git path or URL. Run `ulang add --git DIRECTORY` to resolve a relative path",
            ));
        }
        if self.git.is_none() && self.path.is_none() && self.version.is_none() {
            return Err(err("specify a version, git or path"));
        }
        let refs = [&self.rev, &self.branch, &self.tag];
        let count = refs.iter().filter(|r| r.is_some()).count();
        if count > 1 || (count > 0 && self.git.is_none()) {
            return Err(err("use at most one rev, branch or tag, with git only"));
        }
        if refs
            .into_iter()
            .flatten()
            .any(|s| s.is_empty() || s.starts_with('-') || s.chars().any(char::is_whitespace))
            || self.rev.as_ref().is_some_and(|s| {
                !(7..=64).contains(&s.len()) || !s.bytes().all(|c| c.is_ascii_hexdigit())
            })
        {
            return Err(err(
                "invalid Git reference (rev expects a 7-64 digit commit ID)",
            ));
        }
        if let Some(req) = &self.version {
            VersionReq::parse(req)
                .map_err(|e| err(&format!("invalid SemVer requirement {req:?}: {e}")))?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    pub version: u32,
    pub package: Vec<Locked>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Locked {
    pub name: String,
    pub version: Option<String>,
    pub source: Origin,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, Dependency>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Origin {
    Path {
        path: String,
    },
    Registry {
        sha256: String,
    },
    Git {
        url: String,
        reference: String,
        commit: String,
        sha256: String,
    },
}

impl Origin {
    pub fn checksum(&self) -> Option<&str> {
        match self {
            Self::Path { .. } => None,
            Self::Git { sha256, .. } | Self::Registry { sha256 } => Some(sha256),
        }
    }
}

impl Locked {
    pub fn satisfies(&self, alias: &str, dep: &Dependency) -> bool {
        self.name == dep.name(alias)
            && dep.path.is_none()
            && dep.matches(self.version.as_deref())
            && match &self.source {
                Origin::Path { .. } => false,
                Origin::Registry { .. } => dep.git.is_none(),
                Origin::Git {
                    url,
                    reference,
                    commit,
                    ..
                } => {
                    dep.git.as_ref() == Some(url)
                        && dep.reference() == *reference
                        && dep
                            .rev
                            .as_ref()
                            .is_none_or(|rev| commit.starts_with(&rev.to_ascii_lowercase()))
                }
            }
    }
}

fn hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

impl Lock {
    pub const VERSION: u32 = 1;

    pub fn parse(path: &Path, source: &str) -> Result<Self, Problem> {
        Self::decode(path, source).map_err(|mut problem| {
            problem.message.push_str(". Restore u.lock from version control, or move it aside and run `ulang lock` to resolve again.");
            problem
        })
    }

    fn decode(path: &Path, source: &str) -> Result<Self, Problem> {
        let lock: Self = toml::from_str(source).map_err(|err| Problem {
            path: path.into(),
            span: err.span().unwrap_or(0..0),
            message: format!("invalid u.lock: {}", err.message()),
        })?;
        if lock.version != Self::VERSION {
            return Err(Problem::at(
                path,
                format!("unsupported u.lock version {}", lock.version),
            ));
        }
        let mut managed = HashSet::new();
        let mut locals = HashSet::new();
        for item in &lock.package {
            if !valid_name(&item.name)
                || item
                    .version
                    .as_deref()
                    .is_some_and(|s| Version::parse(s).is_err())
            {
                return Err(Problem::at(path, "invalid package identity in u.lock"));
            }
            if let Some(hash) = item.source.checksum() {
                if !managed.insert(&item.name)
                    || hash.len() != 64
                    || !hex(hash)
                    || item.version.is_none()
                {
                    return Err(Problem::at(
                        path,
                        format!(
                            "duplicate package, missing version or invalid checksum for {:?}",
                            item.name
                        ),
                    ));
                }
            } else if let Origin::Path { path: local } = &item.source
                && (local.is_empty() || !locals.insert(local.as_str()))
            {
                return Err(Problem::at(
                    path,
                    "invalid or duplicate path entry in u.lock",
                ));
            }
            if let Origin::Git { commit, .. } = &item.source
                && (!matches!(commit.len(), 40 | 64) || !hex(commit))
            {
                return Err(Problem::at(path, "invalid Git commit in u.lock"));
            }
            for (alias, dep) in &item.dependencies {
                dep.validate(alias).map_err(|e| Problem::at(path, e))?;
            }
        }
        if !locals.contains(".") {
            return Err(Problem::at(path, "missing root package in u.lock"));
        }
        Ok(lock)
    }

    pub fn managed(&self, name: &str) -> Option<&Locked> {
        self.package
            .iter()
            .find(|p| p.name == name && p.source.checksum().is_some())
    }

    pub fn find(&self, alias: &str, dep: &Dependency) -> Option<&Locked> {
        self.managed(dep.name(alias))
            .filter(|p| p.satisfies(alias, dep))
    }
}
