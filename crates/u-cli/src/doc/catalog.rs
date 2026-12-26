//! Determine the reference root without resolving dependencies, spawning
//! Python, syncing an environment or evaluating a project initializer.
use super::{Item, Options, Reference, extract, links::Targets};
use crate::packages::files;
use miette::{IntoDiagnostic, Result, bail, miette};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
};
use u_syntax::{InterfaceProgram, Program, Stmt, UseTree};
use u_types::ModuleExports;

/// Keep one declaration per standard API. Legacy names still participate
/// in lookup, including spellings no longer declared in the core sources.
/// Project aliases are explicit declarations and keep their own pages.
fn collect_aliases(items: &mut Vec<Item>) {
    let mut aliases = BTreeMap::new();
    for &(owner, old, canonical) in u_syntax::contracts::CORE_ALIASES {
        let id = |name: &str| {
            if owner == "prelude" {
                name.to_owned()
            } else {
                format!("{owner}.{name}")
            }
        };
        if old != canonical {
            aliases.insert(id(old), id(canonical));
        }
    }
    for item in items.iter() {
        if let Some(target) = &item.alias {
            aliases.insert(item.id.clone(), target.clone());
        }
    }
    let mut names: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut hidden = BTreeSet::new();
    for (old, declared) in &aliases {
        let mut canonical = declared;
        let mut visited = BTreeSet::new();
        while let Some(next) = aliases.get(canonical) {
            if !visited.insert(canonical) {
                break;
            }
            canonical = next;
        }
        // Keep broken links visible so --check can report them at source.
        if !aliases.contains_key(canonical) && items.iter().any(|i| i.id == *canonical) {
            names
                .entry(canonical.clone())
                .or_default()
                .push(old.clone());
            hidden.insert(old);
        }
    }
    items.retain_mut(|item| {
        item.alternate_names = names.remove(&item.id).unwrap_or_default();
        !hidden.contains(&item.id)
    });
}

pub(super) struct Catalog {
    pub root: PathBuf,
    pub std: bool,
    pub reference: Reference,
}

pub(super) fn standard(cwd: &Path) -> Result<Catalog> {
    let mut reference = Reference {
        name: "U standard library".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        docs: String::new(),
        items: Vec::new(),
        overview: None,
        library: None,
    };
    for ((name, program), (_, text)) in u_syntax::core_programs().iter().zip(u_syntax::CORE_SOURCES)
    {
        let path = format!("stdlib/core/{name}");
        extract::unit(&mut reference, &path, text, "", program, true);
    }
    extract::interface(
        &mut reference,
        "stdlib/python/python.ui",
        include_str!("../../../../stdlib/python/python.ui"),
    )?;
    collect_aliases(&mut reference.items);
    super::chains::link(&mut reference.items);
    // Keep frequently used collections next to the prelude, before the
    // individual operator protocols. Stable ordering preserves declaration order.
    reference
        .items
        .sort_by_key(|item| match item.group.as_str() {
            "Prelude" => 0,
            "Types" => 1,
            "Array" => 2,
            "Dict" => 3,
            "str" => 4,
            "Option" => 5,
            "Result" => 6,
            "Iterator" => 7,
            "Iterable" => 8,
            "Modules" | "python" => 9,
            "any" | "int" | "bool" | "float" => 10,
            _ => 11,
        });
    finish(reference, cwd.to_owned(), true)
}

pub(super) fn load(cwd: &Path, opts: &Options) -> Result<Catalog> {
    if opts.std {
        return standard(cwd);
    }
    let path = if let Some(path) = &opts.path {
        std::path::absolute(path).into_diagnostic()?
    } else if let Some(path) = files::discover(cwd)? {
        path
    } else {
        if opts.document_private_items {
            bail!("use --path or enter a U project to document private items");
        }
        return standard(cwd);
    };
    if let Some(parent) = path.parent() {
        super::checked_directory(parent, false)?;
    }
    let meta = fs::symlink_metadata(&path).map_err(|e| miette!("{}: {e}", path.display()))?;
    if !meta.is_file() && !meta.is_dir() {
        bail!(
            "expected a regular source file or directory at {}",
            path.display()
        );
    }
    let path = fs::canonicalize(path).into_diagnostic()?;
    let root = if meta.is_file() {
        path.parent().unwrap_or(cwd)
    } else {
        &path
    };
    let package = meta.is_dir() && path.join("u.toml").is_file();
    let mut reference = Reference {
        name: path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        version: String::new(),
        docs: String::new(),
        items: Vec::new(),
        overview: None,
        library: None,
    };
    let src = if package {
        let (_, manifest) = files::manifest(root)?;
        reference.name = manifest.package.name;
        reference.version = manifest.package.version.unwrap_or_default();
        reference.docs = manifest.package.description.unwrap_or_default();
        root.join("src")
    } else {
        root.to_owned()
    };
    let files = if meta.is_file() {
        crate::files::select(Some(path.clone()), crate::files::Selection::Sources)?.files
    } else {
        u_project::source_files(&src, true).into_diagnostic()?
    };
    if files.is_empty() {
        bail!("no U sources in {}", src.display());
    }
    let paths: BTreeSet<_> = files.into_iter().collect();
    let prefix = reference.name.replace('-', "_");
    let entry = if meta.is_file() {
        Some(path.clone())
    } else if package {
        [src.join("lib.u"), src.join("main.u")]
            .into_iter()
            .find(|p| paths.contains(p))
    } else {
        None
    };
    let mut project = Sources {
        root,
        src: &src,
        paths: &paths,
        seen: BTreeSet::new(),
        private: opts.document_private_items,
        package: package.then_some(&prefix),
        units: BTreeMap::new(),
        interfaces: HashMap::new(),
    };
    if let Some(entry) = &entry {
        project.walk(&mut reference, entry.clone(), prefix.clone())?;
    }
    // Only exported modules form the public package API. Explicit folders
    // and --private also describe loose source files, including host stubs.
    if entry.is_none() || opts.document_private_items {
        for file in &paths {
            if project.seen.contains(file) {
                continue;
            }
            let subpath = file.strip_prefix(&src).unwrap_or(file).with_extension("");
            let mut parts = Vec::new();
            if package {
                parts.push(prefix.clone());
            }
            parts.extend(
                subpath
                    .iter()
                    .map(|s| s.to_string_lossy().replace('-', "_")),
            );
            project.walk(&mut reference, file.clone(), parts.join("."))?;
        }
    }
    let mut checked = Checked::default();
    for (path, unit) in &project.units {
        if !unit.deferred.bindings.is_empty() || !unit.deferred.classes.is_empty() {
            project.infer(path, &mut reference, &mut checked, 0);
        }
    }
    if let Some(main) = reference
        .items
        .iter()
        .find(|i| i.kind == "module" && (i.id == prefix || meta.is_file()))
    {
        reference.overview = Some(main.id.clone());
        reference.docs = [main.summary.as_str(), main.docs.as_str()]
            .join("\n\n")
            .trim()
            .into();
    }
    finish(reference, root.to_owned(), false)
}

struct Sources<'a> {
    root: &'a Path,
    src: &'a Path,
    paths: &'a BTreeSet<PathBuf>,
    seen: BTreeSet<PathBuf>,
    private: bool,
    package: Option<&'a str>,
    units: BTreeMap<PathBuf, Unit>,
    interfaces: HashMap<PathBuf, InterfaceProgram>,
}

struct Unit {
    rel: String,
    text: String,
    program: Program,
    deferred: extract::Deferred,
}

#[derive(Default)]
struct Checked<'a> {
    exports: HashMap<PathBuf, Option<ModuleExports>>,
    constructors: extract::Constructors<'a>,
}

impl Sources<'_> {
    /// Shared sibling, containing directory, src precedence. Neither pass
    /// probes the filesystem for additional modules.
    fn locations(&self, importer: &Path, parts: &[String]) -> impl Iterator<Item = PathBuf> {
        let base = importer.parent().unwrap_or(self.src);
        let sibling = importer
            .file_stem()
            .filter(|s| *s != "main")
            .map(|s| base.join(s));
        let relative = parts.iter().collect::<PathBuf>();
        sibling
            .into_iter()
            .chain([base.to_owned(), self.src.to_owned()])
            .map(move |dir| dir.join(&relative))
    }

    fn child(&self, importer: &Path, parts: &[String]) -> Option<PathBuf> {
        self.locations(importer, parts)
            .map(|file| file.with_extension("u"))
            .find(|file| file != importer && self.paths.contains(file))
    }

    /// Imports can name a selected interface or the package library. They
    /// never add files to the public module walk.
    fn imported(&self, importer: &Path, parts: &[String]) -> Option<PathBuf> {
        self.locations(importer, parts)
            .chain(
                (parts.len() == 1 && self.package == Some(parts[0].as_str()))
                    .then(|| self.src.join("lib")),
            )
            .filter(|file| file.with_extension("u") != importer)
            .flat_map(|file| [file.with_extension("u"), file.with_extension("ui")])
            .find(|file| self.paths.contains(file))
    }

    fn walk(&mut self, reference: &mut Reference, entry: PathBuf, id: String) -> Result<()> {
        let mut pending = VecDeque::from([(entry, id)]);
        while let Some((file, module)) = pending.pop_front() {
            if !self.seen.insert(file.clone()) {
                continue;
            }
            let rel = file
                .strip_prefix(self.root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            let text = files::read(&file)?.ok_or_else(|| miette!("missing {rel}"))?;
            if file.extension().is_some_and(|e| e == "ui") {
                if !self.paths.contains(&file.with_extension("u")) {
                    let interface = extract::interface(reference, &rel, &text)?;
                    if u_types::check_interface(&interface, rel, text).is_ok() {
                        self.interfaces.insert(file, interface);
                    }
                }
                continue;
            }
            let program = u_syntax::parse(&rel, &text)?;
            let deferred = extract::unit(reference, &rel, &text, &module, &program, self.private);
            for stmt in &program.items {
                if let u_syntax::Stmt::Mod { paths, public, .. } = stmt
                    && (*public || self.private)
                {
                    for parts in paths {
                        if let Some(name) = parts.last()
                            && let Some(next) = self.child(&file, parts)
                        {
                            pending.push_back((next, format!("{module}.{name}")));
                        }
                    }
                }
            }
            self.units.insert(
                file,
                Unit {
                    rel,
                    text,
                    program,
                    deferred,
                },
            );
        }
        Ok(())
    }

    /// The project resolver consults manifests and the filesystem. Use only
    /// the parsed catalog here. A pending export cuts a cyclic import, while
    /// the checker can still infer unrelated declarations in either module.
    fn infer<'a>(
        &'a self,
        path: &Path,
        reference: &mut Reference,
        checked: &mut Checked<'a>,
        depth: usize,
    ) -> Option<ModuleExports> {
        if let Some(cached) = checked.exports.get(path) {
            return cached.clone();
        }
        let unit = self.units.get(path)?;
        if depth >= 64 {
            return None;
        }
        checked.exports.insert(path.to_owned(), None);
        let mut imports = Vec::new();
        for stmt in u_syntax::statements(&unit.program) {
            match stmt {
                Stmt::Mod { paths, .. } => {
                    imports.extend(paths.iter().map(|p| (p.as_slice(), false)))
                }
                Stmt::Use { tree, .. } => use_paths(tree, &mut imports),
                _ => {}
            }
        }
        let mut modules = HashMap::new();
        let mut interfaces = BTreeMap::new();
        for (parts, member) in imports {
            // A U member takes precedence over a nested module, which
            // takes precedence over a member of a host interface.
            let parent = (member && parts.len() > 1)
                .then(|| &parts[..parts.len() - 1])
                .and_then(|p| self.imported(path, p).map(|file| (p, file)));
            let selected = match parent {
                Some((p, file)) if file.extension().is_some_and(|ext| ext == "u") => {
                    Some((p, file))
                }
                _ => self
                    .imported(path, parts)
                    .map(|file| (parts, file))
                    .or(parent),
            };
            let Some((name, file)) = selected else {
                continue;
            };
            if let Some(module) = self.infer(&file, reference, checked, depth + 1) {
                modules.insert(name.join("."), module);
            } else if let Some(interface) = self.interfaces.get(&file)
                && interface.module.ends_with(name)
            {
                let mut interface = interface.clone();
                interface.module = name.to_vec();
                interfaces.insert(name.join("."), interface);
            }
        }
        let interfaces: Vec<_> = interfaces.into_values().collect();
        let analysis =
            u_types::analyze(&unit.program, &unit.rel, &unit.text, &interfaces, &modules);
        unit.deferred.constructors(
            &unit.rel,
            &unit.text,
            &unit.program,
            &analysis,
            &mut checked.constructors,
            &mut reference.items,
        );
        for (span, ty) in analysis.expr_types.into_iter().rev() {
            if let Some(&index) = unit.deferred.bindings.get(&span)
                && !matches!(ty, u_types::Type::TooComplex)
                && !reference.items[index].inferred
            {
                let item = &mut reference.items[index];
                item.signature.push_str(": ");
                item.signature.push_str(&super::signatures::inferred(&ty));
                item.inferred = true;
            }
        }
        checked
            .exports
            .insert(path.to_owned(), Some(analysis.exports.clone()));
        Some(analysis.exports)
    }
}

fn use_paths<'a>(tree: &'a UseTree, paths: &mut Vec<(&'a [String], bool)>) {
    match tree {
        UseTree::Path { path, .. } => paths.push((path, true)),
        UseTree::Wildcard { path } => paths.push((path, false)),
        UseTree::Group { items, .. } => {
            for item in items {
                use_paths(item, paths);
            }
        }
    }
}

// A module can have an outer declaration and a separate file introduction.
// Merge exactly that pair, independent of directory traversal order.
fn attach_intro(declaration: &mut Item, mut intro: Item) {
    if declaration.summary.is_empty() {
        declaration.summary = std::mem::take(&mut intro.summary);
    }
    let mut paragraphs = Vec::new();
    if !declaration.docs.is_empty() {
        paragraphs.push(std::mem::take(&mut declaration.docs));
    }
    if !intro.summary.is_empty() && intro.summary != declaration.summary {
        paragraphs.push(intro.summary);
    }
    if !intro.docs.is_empty() && !paragraphs.contains(&intro.docs) {
        paragraphs.push(intro.docs);
    }
    declaration.docs = paragraphs.join("\n\n");
    for (old, extra) in [
        (&mut declaration.effects, intro.effects),
        (&mut declaration.related, intro.related),
    ] {
        for name in extra {
            if !old.contains(&name) {
                old.push(name);
            }
        }
    }
    if declaration.alias.is_none() {
        declaration.alias = intro.alias;
    }
}

fn finish(mut reference: Reference, root: PathBuf, std: bool) -> Result<Catalog> {
    let mut ids = BTreeMap::<String, usize>::new();
    let mut merged = BTreeSet::new();
    for mut item in std::mem::take(&mut reference.items) {
        if let Some(&i) = ids.get(&item.id) {
            let prev = &mut reference.items[i];
            if item.kind == "module"
                && prev.kind == "module"
                && item.source.code.is_empty() != prev.source.code.is_empty()
                && merged.insert(item.id.clone())
            {
                if prev.source.code.is_empty() {
                    std::mem::swap(prev, &mut item);
                }
                attach_intro(prev, item);
                continue;
            }
            bail!(
                "duplicate documentation ID {} in {} and {}",
                item.id,
                prev.source.path,
                item.source.path
            );
        }
        ids.insert(item.id.clone(), reference.items.len());
        reference.items.push(item);
    }
    if !std {
        reference.library = Some(Box::new(standard(&root)?.reference));
    }
    // Interfaces can be declared after their implementors, including in
    // another bundled file. Index both directions once all IDs are known.
    let implementations = reference
        .items
        .iter()
        .flat_map(|item| &item.implementations)
        .filter_map(|implementation| {
            let index = ids.get(implementation.interface.as_deref()?)?;
            Some((*index, implementation.clone()))
        })
        .collect::<Vec<_>>();
    for (index, implementation) in implementations {
        if reference.items[index].kind == "interface" {
            reference.items[index].implementations.push(implementation);
        }
    }
    // Resolve against the original declarations before applying the results.
    // Keep unknown links so --check can report them at the original site.
    let targets = Targets::new(&reference);
    let resolved: Vec<_> = reference
        .items
        .iter()
        .map(|item| {
            let id = |name: &String| {
                targets
                    .resolve(&item.id, name)
                    // Preserve an explicit prelude qualification when the
                    // shorter, canonical ID is shadowed by a local item.
                    .filter(|target| {
                        targets
                            .resolve(&item.id, &target.id)
                            .is_some_and(|item| item.id == target.id)
                    })
                    .map_or_else(|| name.clone(), |target| target.id.clone())
            };
            let mut related: Vec<_> = item.related.iter().map(id).collect();
            let alias = item.alias.as_ref().map(id);
            if let Some(name) = &alias
                && !related.contains(name)
            {
                related.insert(0, name.clone());
            }
            (related, alias)
        })
        .collect();
    for (item, (related, alias)) in reference.items.iter_mut().zip(resolved) {
        item.related = related;
        item.alias = alias;
        for signature in std::iter::once(&mut item.signature)
            .chain(item.constructor_signature.iter_mut())
            .chain(&mut item.qualified_signatures)
        {
            *signature = super::signatures::compact(signature);
        }
    }
    Ok(Catalog {
        root,
        std,
        reference,
    })
}
