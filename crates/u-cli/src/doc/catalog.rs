//! Determine the reference root without resolving dependencies, spawning
//! Python, syncing an environment or evaluating a project initializer.
use super::{Item, Options, Reference, extract, links::Targets};
use crate::packages::files;
use miette::{IntoDiagnostic, Result, bail, miette};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
};

pub(super) struct Catalog {
    pub root: PathBuf,
    pub std: bool,
    pub reference: Reference,
}

const INTRO: &str = r#"Every U program has access to the prelude. Use `use python` to access the [Python bridge](python) in Python-enabled builds.

## Choose an operation

- [sort](Array.sort) changes the array in place.
- [as_sorted](Array.as_sorted) gives you a new order over shared elements.
- [to_sorted](Array.to_sorted) recursively copies ordinary U data.
- [is_sorted](Array.is_sorted) checks the order and returns a boolean.

```u
let rows = [[2], [1]]
let order = rows.as_sorted(key: |row| row[0])
let copy = rows.to_sorted(key: |row| row[0])
order[0].push(9)
assert(rows == [[2], [1, 9]])
assert(copy == [[1], [2]])
```

Explicit references, functions, iterators and Python objects keep their identities across deep copies. See [deep_copy](Array.deep_copy) for the precise boundary."#;

pub(super) fn standard(cwd: &Path) -> Result<Catalog> {
    let mut reference = Reference {
        name: "U standard library".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        docs: INTRO.into(),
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
}

impl Sources<'_> {
    /// Use the same sibling, containing directory, src precedence as U imports.
    /// Only files found in the static inventory can become children.
    fn child(&self, importer: &Path, parts: &[String]) -> Option<PathBuf> {
        let base = importer.parent()?;
        let sibling = importer
            .file_stem()
            .filter(|s| *s != "main")
            .map(|s| base.join(s));
        let relative = parts.iter().collect::<PathBuf>().with_extension("u");
        sibling
            .into_iter()
            .chain([base.to_owned(), self.src.to_owned()])
            .map(|dir| dir.join(&relative))
            .find(|file| file != importer && self.paths.contains(file))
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
                    extract::interface(reference, &rel, &text)?;
                }
                continue;
            }
            let program = u_syntax::parse(&rel, &text)?;
            extract::unit(reference, &rel, &text, &module, &program, self.private);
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
        }
        Ok(())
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
        if item.signature.contains('#') {
            item.signature = super::signatures::without_comments(&item.signature);
        }
    }
    Ok(Catalog {
        root,
        std,
        reference,
    })
}
