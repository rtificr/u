use super::{
    distribute, files,
    native::Options,
    registry,
    resolve::{Graph, Key},
};
use crate::output;
use miette::{IntoDiagnostic, Result, bail};
use semver::Version;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use u_project::package::Origin;

fn label(graph: &Graph, key: &Key) -> String {
    let package = &graph.nodes[key].package;
    let mut name = package.name.clone();
    if let Some(version) = &package.version {
        let _ = write!(name, " v{version}");
    }
    match &package.source {
        Origin::Path { path } => {
            let _ = write!(name, " ({path})");
        }
        Origin::Git { commit, .. } => {
            let _ = write!(name, " (git {})", &commit[..12]);
        }
        Origin::Registry { .. } => {}
    }
    name
}

fn roots<'a>(graph: &'a Graph, args: &Options) -> Result<Vec<&'a Key>> {
    if args.package.is_empty() {
        return Ok(graph
            .nodes
            .iter()
            .filter_map(|(key, node)| {
                let show = if args.invert {
                    node.edges.is_empty()
                } else {
                    *key == Graph::root()
                };
                show.then_some(key)
            })
            .collect());
    }
    let mut selected = BTreeSet::new();
    for name in &args.package {
        if let Some(key) = graph.nodes[&Graph::root()].edges.get(name) {
            selected.insert(key);
            continue;
        }
        let mut found = graph.nodes.iter().filter(|(_, n)| &n.package.name == name);
        let Some((key, _)) = found.next() else {
            bail!("no U package named {name:?} in this dependency graph");
        };
        if found.next().is_some() {
            bail!("multiple U packages named {name:?}. Select a direct dependency alias instead");
        }
        selected.insert(key);
    }
    Ok(selected.into_iter().collect())
}

fn tree(graph: &Graph, args: &Options) -> Result<String> {
    let mut edges = BTreeMap::<Key, Vec<(String, Key)>>::new();
    for (from, node) in &graph.nodes {
        for (alias, to) in &node.edges {
            if args.invert {
                edges
                    .entry(to.clone())
                    .or_default()
                    .push((node.package.name.clone(), from.clone()));
            } else {
                edges
                    .entry(from.clone())
                    .or_default()
                    .push((alias.clone(), to.clone()));
            }
        }
    }
    let mut text = String::new();
    let mut seen = BTreeMap::new();
    let mut packages = Vec::new();
    for start in roots(graph, args)? {
        let mut pending = vec![(String::new(), start, 0)];
        while let Some((alias, key, level)) = pending.pop() {
            // A shallower path can expose more children under --depth.
            let previous = seen.get(key).copied();
            let again = previous.is_some_and(|depth| args.depth.is_none() || depth <= level);
            if !again {
                seen.insert(key, level);
            }
            if args.json {
                if previous.is_none() {
                    packages.push(&graph.nodes[key].package);
                }
            } else {
                text.push_str(&"  ".repeat(level));
                if !alias.is_empty() && alias != graph.nodes[key].package.name {
                    let _ = write!(text, "{alias} -> ");
                }
                text.push_str(&label(graph, key));
                if again {
                    text.push_str(" (*)");
                }
                text.push('\n');
            }
            if !again
                && level < args.depth.unwrap_or(usize::MAX)
                && let Some(children) = edges.get(key)
            {
                pending.extend(
                    children
                        .iter()
                        .rev()
                        .map(|(alias, target)| (alias.clone(), target, level + 1)),
                );
            }
        }
    }
    if args.json {
        return serde_json::to_string_pretty(&json!({
            "version": u_project::package::Lock::VERSION,
            "package": packages
        }))
        .into_diagnostic();
    }
    Ok(text)
}

pub(super) fn show(graph: &Graph, action: &str, args: &Options) -> Result<()> {
    let mut text = String::new();
    let pretty = |value| serde_json::to_string_pretty(&value).into_diagnostic();
    if action == "outdated" {
        let location = distribute::registry_path(args.registry.clone())?;
        let mut rows = Vec::new();
        for node in graph.nodes.values() {
            let item = &node.package;
            if !matches!(item.source, Origin::Registry { .. }) {
                continue;
            }
            let current = Version::parse(item.version.as_deref().unwrap()).into_diagnostic()?;
            if let Some(latest) = registry::versions(&location, &item.name)?
                .into_iter()
                .rev()
                .find(|v| v.pre.is_empty())
                && latest > current
            {
                rows.push(json!({"name":item.name, "current":current.to_string(), "latest":latest.to_string()}));
                let _ = writeln!(text, "{} {current} -> {latest}", item.name);
            }
        }
        if args.json {
            text = pretty(json!(rows))?;
        }
    } else if action == "tree"
        && (!args.json || !args.package.is_empty() || args.depth.is_some() || args.invert)
    {
        text = tree(graph, args)?;
    } else if args.json || matches!(action, "metadata" | "export") {
        text = pretty(json!(graph.lock()))?;
    } else if action == "list" {
        for key in graph.nodes.keys().filter(|k| **k != Graph::root()) {
            let _ = writeln!(text, "{}", label(graph, key));
        }
    } else {
        bail!("unsupported project command {action}");
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if let Some(path) = &args.output {
        files::replace(path, None, &text)
    } else {
        output::text(&text)
    }
}
