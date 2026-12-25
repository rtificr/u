//! Changes are prepared in memory. Keep comments, layout, other tables and
//! every unrelated dependency exactly as the author wrote them.
use super::{
    create::library_id,
    distribute, files, git,
    native::Options,
    resolve::{self, Policy},
};
use miette::{IntoDiagnostic, Result, bail, miette};
use semver::Version;
use std::{collections::BTreeMap, path::Path};
use toml_edit::{DocumentMut, InlineTable, Item, Table, Value, value};
use u_project::{package::Dependency, valid_name};

pub(super) fn edit(
    root: &Path,
    original: &str,
    action: &str,
    args: &Options,
    policy: &mut Policy,
) -> Result<String> {
    let mut doc = original.parse::<DocumentMut>().into_diagnostic()?;
    if action == "version" {
        let [target] = args.packages.as_slice() else {
            bail!("supply one version or major, minor, patch");
        };
        let mut version = Version::parse(
            doc["package"]
                .get("version")
                .and_then(Item::as_str)
                .unwrap_or("0.0.0"),
        )
        .into_diagnostic()?;
        let bump = |v: u64| {
            v.checked_add(1)
                .ok_or_else(|| miette!("package version overflow"))
        };
        version = match target.as_str() {
            "major" => Version::new(bump(version.major)?, 0, 0),
            "minor" => Version::new(version.major, bump(version.minor)?, 0),
            "patch" => Version::new(version.major, version.minor, bump(version.patch)?),
            text => Version::parse(text).into_diagnostic()?,
        };
        let entry = &mut doc["package"]["version"];
        set(entry, value(version.to_string()));
        return Ok(doc.to_string());
    }
    let section = if args.dev {
        "dev-dependencies"
    } else {
        "dependencies"
    };
    if !doc.contains_key(section) {
        doc[section] = Item::Table(Table::new());
    }
    let mut aliases = BTreeMap::new();
    if action == "add" {
        // Keep removal and updates usable even for older manifests containing
        // module-only packages. Check only aliases touched by this command.
        for group in ["dependencies", "dev-dependencies"] {
            if let Some(table) = doc.get(group).and_then(Item::as_table_like) {
                for (alias, _) in table.iter() {
                    aliases.insert(alias.replace('-', "_"), alias.to_owned());
                }
            }
        }
    }
    let deps = doc[section]
        .as_table_like_mut()
        .ok_or_else(|| miette!("{section} must be a table"))?;
    if action == "remove" {
        if args.packages.is_empty() {
            bail!("supply a U dependency name to remove");
        }
        for alias in &args.packages {
            if deps.remove(alias).is_none() {
                bail!("dependency {alias:?} is not present in [{section}]");
            }
        }
    } else {
        for (alias, dep) in additions(root, args, policy)? {
            dep.validate(&alias).map_err(|e| miette!("{e}"))?;
            let id = if dep.path.as_deref().is_some_and(|path| {
                let src = root.join(path).join("src");
                !src.join("lib.u").is_file() && !src.join("lib.ui").is_file()
            }) {
                // Legacy path packages expose their own individual module names.
                alias.replace('-', "_")
            } else {
                library_id(&alias)?
            };
            if let Some(other) = aliases.insert(id.clone(), alias.clone())
                && other != alias
            {
                bail!(
                    "dependencies {other:?} and {alias:?} both use the import {id:?}. Choose a different alias with --name or --rename."
                );
            }
            let item = render(&dep);
            if let Some(old) = deps.get_mut(&alias) {
                set(old, item);
            } else {
                deps.insert(&alias, item);
            }
        }
    }
    Ok(doc.to_string())
}

fn set(entry: &mut Item, mut item: Item) {
    if let (Some(old), Some(new)) = (entry.as_value(), item.as_value_mut()) {
        *new.decor_mut() = old.decor().clone();
    }
    *entry = item;
}

fn render(dep: &Dependency) -> Item {
    if dep.package.is_none() && dep.path.is_none() && dep.git.is_none() {
        return value(dep.version.as_ref().unwrap());
    }
    let mut table = InlineTable::new();
    for (k, v) in [
        ("package", dep.package.as_deref()),
        ("path", dep.path.as_deref().and_then(Path::to_str)),
        ("version", dep.version.as_deref()),
        ("git", dep.git.as_deref()),
        ("branch", dep.branch.as_deref()),
        ("tag", dep.tag.as_deref()),
        ("rev", dep.rev.as_deref()),
    ] {
        if let Some(s) = v {
            table.insert(k, Value::from(s));
        }
    }
    table.fmt();
    value(table)
}

fn additions(
    root: &Path,
    args: &Options,
    policy: &mut Policy,
) -> Result<Vec<(String, Dependency)>> {
    let mut result = Vec::new();
    let mut insert = |name: String, mut dep: Dependency| -> Result<()> {
        let alias = args.name.clone().unwrap_or_else(|| name.clone());
        if name != alias {
            dep.package = Some(name);
        }
        if result.iter().any(|(key, _)| key == &alias) {
            bail!("duplicate dependency {alias:?}");
        }
        result.push((alias, dep));
        Ok(())
    };
    if args.path.is_some() || args.git.is_some() {
        if !args.packages.is_empty() {
            bail!("use --name ALIAS with --path/--git instead of a package spec");
        }
        if args.exact {
            bail!("--exact requires a registry package");
        }
        if let Some(path) = &args.path {
            let absolute = std::path::absolute(path).into_diagnostic()?;
            let path = absolute.canonicalize().map_err(|e| {
                miette!("cannot find U dependency at {}: {e}. Pass --path the directory containing u.toml.", absolute.display())
            })?;
            if !path.is_dir() {
                bail!(
                    "expected the directory containing u.toml for --path, found {}",
                    path.display()
                );
            }
            let package = files::manifest(&path)?.1.package;
            let path = files::relative(root, &path)?;
            insert(
                package.name,
                Dependency {
                    path: Some(path.into()),
                    ..Default::default()
                },
            )?;
        } else if let Some(url) = &args.git {
            let url = git::normalize_source(url, args.rev.as_deref())?;
            let dep = Dependency {
                git: Some(url.clone()),
                rev: args.rev.clone(),
                branch: args.branch.clone(),
                tag: args.tag.clone(),
                ..Default::default()
            };
            dep.validate("git").map_err(|e| miette!("{e}"))?;
            let reference = dep.reference();
            let (commit, data) = resolve::fetch(&url, &reference, policy.offline)?;
            insert(data.name.clone(), dep)?;
            policy.initial_git = Some((url, reference, commit, data));
        }
    } else {
        if args.packages.is_empty() {
            bail!("supply name[@version], --path DIRECTORY or --git URL");
        }
        if args.name.is_some() && args.packages.len() != 1 {
            bail!("--name can only rename one dependency");
        }
        for spec in &args.packages {
            let (name, constraint) = spec
                .split_once('@')
                .map_or((spec.as_str(), None), |(n, r)| (n, Some(r)));
            if !valid_name(name) {
                bail!("invalid U package name {name:?}");
            }
            let requirement = match constraint {
                Some("") => {
                    bail!("missing version after @ for {name}");
                }
                Some(s) => s.into(),
                None => {
                    let dir = distribute::registry_path(policy.registry.clone())?;
                    super::cache::versions(&dir, name, policy.offline)?
                        .into_iter()
                        .rev()
                        .find(|v| v.pre.is_empty())
                        .ok_or_else(|| miette!("no stable release of {name} in {}", dir.display()))?
                        .to_string()
                }
            };
            let requirement = if args.exact {
                format!(
                    "={}",
                    Version::parse(requirement.trim_start_matches('=')).into_diagnostic()?
                )
            } else {
                requirement
            };
            insert(
                name.into(),
                Dependency {
                    version: Some(requirement),
                    ..Default::default()
                },
            )?;
        }
    }
    Ok(result)
}
