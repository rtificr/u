//! One coherent version per registry/Git package. Solve the whole graph
//! before changing a manifest, lockfile or project installation.
use super::{
    cache, distribute, files, git,
    registry::{self, Archive},
};
use miette::{IntoDiagnostic, Result, WrapErr, bail};
use semver::Version;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
};
use u_project::package::{Dependency, Lock, Locked, Manifest, Origin};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Key {
    Local(String),
    Managed(String),
}

pub(super) struct Node {
    pub(super) package: Locked,
    pub(super) edges: BTreeMap<String, Key>,
    pub(super) source: Option<Archive>,
    pub(super) discovered: Option<Discovery>,
    pub(super) installed: bool,
}

/// A lock authenticates an archive's contents, but does not establish which
/// registry or Git reference supplied it. Only index observed sources.
pub(super) enum Discovery {
    Registry(PathBuf),
    Git(String),
}

type Edge = (Key, String, Key);

#[derive(Default)]
pub(super) struct Graph {
    pub(super) nodes: BTreeMap<Key, Node>,
    pending: VecDeque<Edge>,
    order: Vec<Key>,
    edges: usize,
    archive_bytes: usize,
}

impl Graph {
    pub(super) fn root() -> Key {
        Key::Local(".".into())
    }

    pub(super) fn lock(&self) -> Lock {
        let root = Self::root();
        let first = self.nodes[&root].package.clone();
        let package = std::iter::once(first)
            .chain(
                self.nodes
                    .iter()
                    .filter(|(k, _)| **k != root)
                    .map(|(_, n)| n.package.clone()),
            )
            .collect();
        Lock {
            version: Lock::VERSION,
            package,
        }
    }

    fn insert(&mut self, root: &Path, key: Key, mut node: Node) -> Result<()> {
        if self.nodes.len() >= 4096 || self.edges + node.package.dependencies.len() > 32768 {
            bail!("U dependency graph exceeds the package or edge limit");
        }
        self.archive_bytes += node.source.as_ref().map_or(0, |data| data.bytes.len());
        if self.archive_bytes > 256 * 1024 * 1024 {
            bail!("U dependency archives exceed 256 MiB in aggregate");
        }
        for (alias, dep) in node.package.dependencies.iter().rev() {
            let target = match (&dep.path, &key) {
                (Some(path), Key::Local(directory)) => {
                    let dir = root.join(directory).join(path);
                    let dir = dir.canonicalize().into_diagnostic().wrap_err_with(|| {
                        format!("cannot find path dependency {alias:?} at {}", dir.display())
                    })?;
                    Key::Local(files::relative(root, &dir)?)
                }
                (Some(_), Key::Managed(_)) => {
                    bail!(
                        "{} depends on a local path. Published packages may only use portable sources.",
                        node.package.name
                    );
                }
                (None, _) => {
                    if let Some(url) = &dep.git
                        && matches!(&key, Key::Managed(_))
                    {
                        git::remote(url)?;
                    }
                    Key::Managed(dep.name(alias).into())
                }
            };
            self.pending
                .push_front((key.clone(), alias.clone(), target.clone()));
            node.edges.insert(alias.clone(), target);
        }
        self.edges += node.edges.len();
        self.order.push(key.clone());
        self.nodes.insert(key, node);
        Ok(())
    }

    fn validate(
        &self,
        key: &Key,
        stack: &mut Vec<Key>,
        seen: &mut BTreeSet<Key>,
    ) -> Result<(), String> {
        if stack.len() >= 128 {
            return Err("package nesting exceeds 128 levels".into());
        }
        if stack.contains(key) {
            let chain = stack
                .iter()
                .chain([key])
                .map(|k| self.nodes[k].package.name.as_str())
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(format!("cyclic dependency: {chain}"));
        }
        if seen.insert(key.clone()) {
            stack.push(key.clone());
            for target in self.nodes[key].edges.values() {
                self.validate(target, stack, seen)?;
            }
            stack.pop();
        }
        Ok(())
    }
}

pub(super) fn local(manifest: &Manifest, path: String) -> Node {
    Node {
        package: Locked {
            name: manifest.package.name.clone(),
            version: manifest.package.version.clone(),
            dependencies: manifest.requirements(path == "."),
            source: Origin::Path { path },
        },
        edges: BTreeMap::new(),
        source: None,
        installed: true,
        discovered: None,
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum Need {
    /// A read-only operation may inspect locked metadata without fetching.
    Metadata,
    /// Check that the project itself has the correct files, with no repair.
    Installed,
    #[default]
    Sources,
}

#[derive(Default)]
pub(super) struct Policy {
    pub(super) registry: Option<PathBuf>,
    pub(super) vendor: Option<PathBuf>,
    pub(super) strict: bool,
    pub(super) offline: bool,
    pub(super) upgrade: bool,
    pub(super) targets: BTreeSet<String>,
    pub(super) need: Need,
    pub(super) initial_git: Option<(String, String, String, Archive)>,
}

pub(super) fn solve(
    root: &Path,
    manifest: &Manifest,
    old: Option<&Lock>,
    policy: Policy,
) -> Result<Graph> {
    if policy.strict && old.is_none() {
        bail!("u.lock is missing. Run `ulang lock` first.");
    }
    if policy.strict && policy.need == Need::Sources {
        // Validate every manifest, including transitive path requirements,
        // before touching a registry or starting Git for a locked operation.
        solve(
            root,
            manifest,
            old,
            Policy {
                strict: true,
                offline: true,
                need: Need::Metadata,
                ..Default::default()
            },
        )?;
    }
    let mut graph = Graph::default();
    graph.insert(root, Graph::root(), local(manifest, ".".into()))?;
    let mut solver = Solver {
        root,
        old,
        policy,
        steps: 0,
    };
    let solved = solver.search(graph)?;
    if solver.policy.strict && old != Some(&solved.lock()) {
        bail!("u.lock is out of date. Run `ulang lock` to update it.");
    }
    for name in &solver.policy.targets {
        if !solved.nodes.contains_key(&Key::Managed(name.clone())) {
            bail!("no versioned or Git dependency named {name:?} in this U project");
        }
    }
    Ok(solved)
}

struct Solver<'a> {
    root: &'a Path,
    old: Option<&'a Lock>,
    policy: Policy,
    steps: usize,
}

enum Choice {
    Pinned(Locked),
    Registry(Version),
    Git,
}

/// The selected package at a decision can be replaced without copying the
/// entire dependency graph. Track previous causes too: if every version of a
/// package fails for a different reason, any of those constraints can matter.
struct Decision {
    edge: Edge,
    checkpoint: usize,
    choices: std::vec::IntoIter<Choice>,
    causes: BTreeSet<Key>,
}

impl Graph {
    /// Walk reverse dependency edges only when a conflict occurs. Unrelated
    /// siblings have no bearing on this constraint and need no permutations.
    fn causes(&self, key: &Key) -> BTreeSet<Key> {
        let mut required_by = BTreeMap::<&Key, Vec<&Key>>::new();
        for (parent, node) in &self.nodes {
            for dependency in node.edges.values() {
                required_by.entry(dependency).or_default().push(parent);
            }
        }
        let mut result = BTreeSet::new();
        let mut pending = vec![key];
        while let Some(key) = pending.pop() {
            if result.insert(key.clone())
                && let Some(owners) = required_by.get(key)
            {
                pending.extend(owners);
            }
        }
        result
    }

    fn rewind(&mut self, checkpoint: usize) {
        for key in self.order.drain(checkpoint..) {
            let node = self.nodes.remove(&key).unwrap();
            self.archive_bytes -= node.source.as_ref().map_or(0, |a| a.bytes.len());
            self.edges -= node.edges.len();
        }
        self.pending.clear();
        // Recheck every edge from retained nodes. Some of these were still
        // pending at the decision, including edges to already selected nodes.
        for parent in &self.order {
            for (alias, target) in self.nodes[parent].edges.iter().rev() {
                self.pending
                    .push_front((parent.clone(), alias.clone(), target.clone()));
            }
        }
    }
}

impl Solver<'_> {
    fn search(&mut self, mut graph: Graph) -> Result<Graph> {
        let mut decisions = Vec::<Decision>::new();
        let mut retry = None;
        'solve: loop {
            let (failed, reason) = loop {
                let (edge, forced) = if let Some((edge, choice)) = retry.take() {
                    (edge, Some(choice))
                } else if let Some(edge) = graph.pending.pop_front() {
                    (edge, None)
                } else {
                    let mut stack = Vec::new();
                    if let Err(reason) =
                        graph.validate(&Graph::root(), &mut stack, &mut BTreeSet::new())
                    {
                        break (stack.pop().unwrap_or_else(Graph::root), reason);
                    }
                    return Ok(graph);
                };
                self.steps += 1;
                if self.steps > 100_000 {
                    bail!(
                        "U dependency resolution exceeded 100000 steps; narrow your requirements"
                    );
                }
                let (parent, alias, key) = edge;
                let owner = &graph.nodes[&parent].package;
                let dep = &owner.dependencies[&alias];
                let name = dep.name(&alias);
                if let Some(chosen) = graph.nodes.get(&key) {
                    let selected = &chosen.package;
                    if dep.path.is_some() {
                        self.check_path(selected, &alias, dep)?;
                    } else if !selected.satisfies(&alias, dep) {
                        break (
                            key,
                            format!(
                                "{} requires {name} {} but another dependency selected {} {} with incompatible constraints or source",
                                owner.name,
                                dep.version.as_deref().unwrap_or("from Git"),
                                selected.name,
                                selected.version.as_deref().unwrap_or("?")
                            ),
                        );
                    }
                    continue;
                }
                if let Key::Local(path) = &key {
                    let directory = self.root.join(path);
                    if !directory.join("src").is_dir() {
                        bail!(
                            "dependency {alias:?} is missing its source directory {}",
                            directory.join("src").display()
                        );
                    }
                    let node = local(&files::manifest(&directory)?.1, path.clone());
                    self.check_path(&node.package, &alias, dep)?;
                    graph.insert(self.root, key, node)?;
                    continue;
                }
                let choice = if let Some(choice) = forced {
                    choice
                } else {
                    let mut choices = self.choices(&alias, dep)?.into_iter();
                    let Some(first) = choices.next() else {
                        let hint = if self.policy.strict {
                            "u.lock is missing a compatible entry. Run `ulang lock`."
                        } else {
                            "check the registry or your version requirements"
                        };
                        break (
                            key,
                            format!(
                                "{} requires {name} {}. {hint}",
                                owner.name,
                                dep.version.as_deref().unwrap_or("from Git")
                            ),
                        );
                    };
                    if choices.len() > 0 {
                        decisions.push(Decision {
                            edge: (parent, alias.clone(), key.clone()),
                            checkpoint: graph.order.len(),
                            choices,
                            causes: BTreeSet::new(),
                        });
                    }
                    first
                };
                // I/O and integrity errors are fatal, never an excuse to
                // silently downgrade to a different version.
                let node = self.materialize(name, dep, choice)?;
                if !node.package.satisfies(&alias, dep) {
                    break (
                        key,
                        format!(
                            "selected {name} does not satisfy the requirement in {}",
                            owner.name
                        ),
                    );
                }
                graph.insert(self.root, key, node)?;
            };

            let mut causes = graph.causes(&failed);
            while let Some(mut decision) = decisions.pop() {
                if !causes.contains(&decision.edge.2) {
                    continue;
                }
                if let Some(next) = decision.choices.next() {
                    graph.rewind(decision.checkpoint);
                    decision
                        .causes
                        .extend(causes.into_iter().filter(|k| graph.nodes.contains_key(k)));
                    retry = Some((decision.edge.clone(), next));
                    decisions.push(decision);
                    continue 'solve;
                }
                causes.extend(decision.causes);
            }
            bail!("cannot resolve U dependencies: {reason}");
        }
    }

    fn check_path(&self, p: &Locked, alias: &str, dep: &Dependency) -> Result<()> {
        if dep.package.as_ref().is_some_and(|name| name != &p.name)
            || !dep.matches(p.version.as_deref())
        {
            bail!("path dependency {alias:?} has an incompatible name or version");
        }
        Ok(())
    }

    fn choices(&self, alias: &str, dep: &Dependency) -> Result<Vec<Choice>> {
        let name = dep.name(alias);
        let pin = self.old.and_then(|lock| lock.find(alias, dep));
        let upgrading = self.policy.upgrade || self.policy.targets.contains(name);
        if self.policy.strict || (dep.git.is_some() && !upgrading && pin.is_some()) {
            return Ok(pin.cloned().map(Choice::Pinned).into_iter().collect());
        }
        if dep.git.is_some() {
            return Ok(vec![Choice::Git]);
        }
        let registry = distribute::registry_path(self.policy.registry.clone())?;
        let versions = cache::versions(&registry, name, self.policy.offline)?;
        let mut choices = Vec::new();
        if !upgrading && let Some(pin) = pin {
            choices.push(Choice::Pinned(pin.clone()));
        }
        let mut included = false;
        for version in versions.into_iter().rev() {
            let required = version.to_string();
            if !dep.matches(Some(&required)) {
                continue;
            }
            if let Some(pin) = pin
                && pin.version.as_deref() == Some(&required)
            {
                included = true;
                if upgrading {
                    choices.push(Choice::Pinned(pin.clone()));
                }
            } else {
                choices.push(Choice::Registry(version));
            }
        }
        if upgrading
            && !included
            && let Some(pin) = pin
        {
            // An unavailable registry should never silently downgrade a lock.
            let version = Version::parse(pin.version.as_deref().unwrap()).into_diagnostic()?;
            let index =
                choices.partition_point(|c| matches!(c, Choice::Registry(v) if v > &version));
            choices.insert(index, Choice::Pinned(pin.clone()));
        }
        Ok(choices)
    }

    fn materialize(&mut self, name: &str, dep: &Dependency, choice: Choice) -> Result<Node> {
        let mut discovered = None;
        let (archive, origin, installed, pinned) = match choice {
            Choice::Pinned(pin) => {
                if self.policy.need == Need::Metadata {
                    return Ok(Node {
                        package: pin,
                        source: None,
                        edges: BTreeMap::new(),
                        installed: false,
                        discovered: None,
                    });
                }
                let (archive, installed) = self.pinned(&pin, &mut discovered)?;
                (archive, pin.source.clone(), installed, Some(pin))
            }
            Choice::Registry(version) => {
                let data = self.registry(name, &version, &mut discovered)?;
                let origin = Origin::Registry {
                    sha256: data.sha256.clone(),
                };
                (data, origin, false, None)
            }
            Choice::Git => {
                let url = dep.git.as_ref().unwrap();
                let reference = dep.reference();
                let (commit, data) = if self
                    .policy
                    .initial_git
                    .as_ref()
                    .is_some_and(|(u, r, _, _)| u == url && r == &reference)
                {
                    let (_, _, commit, archive) = self.policy.initial_git.take().unwrap();
                    (commit, archive)
                } else {
                    fetch(url, &reference, self.policy.offline)?
                };
                let origin = Origin::Git {
                    url: url.clone(),
                    reference: reference.clone(),
                    commit,
                    sha256: data.sha256.clone(),
                };
                // Offline remote lookups must not move a live branch pointer.
                if !self.policy.offline || local_git(url) {
                    discovered = Some(Discovery::Git(reference));
                }
                (data, origin, false, None)
            }
        };
        if archive.name != name {
            bail!("expected U package {name:?}, found {:?}", archive.name);
        }
        let source = archive.manifest()?;
        let manifest =
            Manifest::parse(Path::new(name).join("u.toml").as_path(), &source).into_diagnostic()?;
        if matches!(origin, Origin::Registry { .. }) && manifest.package.version.is_none() {
            bail!("registry package {name} needs an explicit version");
        }
        let package = Locked {
            name: archive.name.clone(),
            version: Some(archive.version.to_string()),
            source: origin,
            dependencies: manifest.requirements(false),
        };
        if let Some(pin) = &pinned
            && pin != &package
        {
            bail!(
                "{} does not match its locked name, version, checksum or dependencies",
                pin.name
            );
        }
        if let Some(old) = self.old.and_then(|l| l.managed(name)) {
            let same = match (&old.source, &package.source) {
                (Origin::Registry { .. }, Origin::Registry { .. }) => {
                    old.version == package.version
                }
                (Origin::Git { commit: a, .. }, Origin::Git { commit: b, .. }) => a == b,
                _ => false,
            };
            if same && old.source.checksum() != package.source.checksum() {
                bail!("immutable source checksum changed for {name}");
            }
        }
        Ok(Node {
            package,
            source: Some(archive),
            discovered,
            edges: BTreeMap::new(),
            installed,
        })
    }

    fn registry(
        &self,
        name: &str,
        version: &Version,
        discovered: &mut Option<Discovery>,
    ) -> Result<Archive> {
        let directory = distribute::registry_path(self.policy.registry.clone())?;
        let path = registry::file(&directory, name, version);
        let data = if files::directory(&directory, false)?
            && files::directory(&directory.join(name), false)?
            && files::present(&path)?
        {
            *discovered = Some(Discovery::Registry(directory.clone()));
            registry::load(&path)?
        } else if self.policy.offline
            && let Some(cached) = cache::cached_release(&directory, name, version)?
        {
            cached
        } else {
            bail!(
                "missing {name} {version} in {} and no matching cached archive. Use --registry DIRECTORY or --vendor DIRECTORY.",
                directory.display()
            );
        };
        if data.name != name || data.version != *version {
            bail!(
                "registry entry {} has the wrong package identity",
                path.display()
            );
        }
        Ok(data)
    }

    fn pinned(&self, pin: &Locked, discovered: &mut Option<Discovery>) -> Result<(Archive, bool)> {
        let hash = pin.source.checksum().unwrap();
        if let Some(data) = cache::installed(self.root, hash)? {
            return Ok((data, true));
        }
        if self.policy.need == Need::Installed {
            bail!("{} is not installed. Run `ulang sync`.", pin.name);
        }
        if let Some(dir) = &self.policy.vendor
            && let Some(data) = cache::load(dir, hash)?
        {
            return Ok((data, false));
        }
        if let Some(data) = cache::load(&cache::objects()?, hash)? {
            return Ok((data, false));
        }
        let data = match &pin.source {
            Origin::Git { url, commit, .. } => {
                let (resolved, archive) = fetch(url, commit, self.policy.offline)?;
                if &resolved != commit {
                    bail!("Git commit mismatch for {}", pin.name);
                }
                // We saw the exact commit, not the current tip of the branch.
                *discovered = Some(Discovery::Git(commit.clone()));
                archive
            }
            Origin::Registry { .. } => self.registry(
                &pin.name,
                &Version::parse(pin.version.as_deref().unwrap()).into_diagnostic()?,
                discovered,
            )?,
            Origin::Path { .. } => unreachable!(),
        };
        if data.sha256 != hash {
            bail!("checksum mismatch for {} against u.lock", pin.name);
        }
        Ok((data, false))
    }
}

fn local_git(url: &str) -> bool {
    Path::new(url).is_absolute() || url.starts_with("file://")
}

pub(super) fn fetch(url: &str, reference: &str, offline: bool) -> Result<(String, Archive)> {
    let disconnected = offline && !local_git(url);
    if disconnected {
        git::remote(url)?;
    }
    if let Some(hit) = cache::git::lookup(url, reference, disconnected)? {
        return Ok(hit);
    }
    if disconnected {
        bail!(
            "Git source unavailable offline. Run `ulang fetch` with network access or supply a vendor directory."
        );
    }
    git::fetch(url, reference)
}
