//! Resolve complete programs before evaluation. All consumers use the same
//! absolute paths, including for unsaved files supplied by the editor.
use crate::{
    Analysis, AnalysisCache, Overlays, Problem, Project,
    cache::{Cache, parse_interface, parse_program},
    canonical,
    manifest::Packages,
    read,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use u_syntax::{Expr, ExprKind, InterfaceProgram, Span, Stmt, UseTree};
use u_types::ModuleExports;

#[derive(Clone, PartialEq, Eq)]
struct Candidate {
    source: Option<PathBuf>,
    interface: Option<PathBuf>,
    library: bool,
}

/// Resolve both files in one directory together. Never attach another
/// package's interface to a local implementation of the same name.
fn find_module(
    importer: &Path,
    parts: &[String],
    project: Option<&Project>,
    overlays: &Overlays,
) -> Result<Option<Candidate>, String> {
    if parts.is_empty()
        || parts.iter().any(|part| {
            part.is_empty() || part == "." || part == ".." || part.contains(['/', '\\'])
        })
    {
        return Ok(None);
    }
    let at = |module: PathBuf, library: bool| -> Result<Option<Candidate>, String> {
        let existing = |extension: &str| -> Result<Option<PathBuf>, String> {
            let file = module.with_extension(extension);
            if !file.is_file() && !overlays.contains_key(&file) {
                return Ok(None);
            }
            let path = canonical(&file);
            if path != file && file.ancestors().any(|p| p.ends_with(".u/packages")) {
                return Err(format!(
                    "installed U package contains a redirected module {}. Restore it with `ulang sync`.",
                    file.display()
                ));
            }
            Ok(Some(path))
        };
        let source = existing("u")?;
        if source.as_deref() == Some(importer) {
            return Ok(None);
        }
        let interface = existing("ui")?;
        Ok(
            (source.is_some() || interface.is_some()).then_some(Candidate {
                source,
                interface,
                library,
            }),
        )
    };
    let in_directory = |base: &Path| at(base.join(parts.iter().collect::<PathBuf>()), false);
    let base = importer.parent().unwrap_or(Path::new("."));
    let sibling = importer
        .file_stem()
        .filter(|s| *s != "main")
        .map(|stem| base.join(stem));
    let local = sibling
        .into_iter()
        .chain([base.to_path_buf()])
        .chain(project.map(|p| p.root.join("src")));
    for directory in local {
        if let Some(candidate) = in_directory(&directory)? {
            return Ok(Some(candidate));
        }
    }
    let mut found = None;
    if let Some(project) = project {
        // Libraries have a conventional entry module. Keep sibling and
        // src/<name>.u precedence for existing projects and path dependencies.
        let library = |name: &str, dir: &Path| {
            if parts.len() == 1 && name.replace('-', "_") == parts[0] {
                at(dir.join("lib"), true)
            } else {
                Ok(None)
            }
        };
        if let Some(candidate) = library(&project.name, &project.root.join("src"))? {
            return Ok(Some(candidate));
        }
        // Look for explicit aliases before considering loose modules. An
        // installed package never exports its entry points by filename.
        // Legacy path packages retain their direct module lookup order.
        for aliases in [true, false] {
            for (alias, base) in &project.dependencies {
                let installed = base
                    .ancestors()
                    .nth(2)
                    .is_some_and(|p| p.ends_with(".u/packages"));
                let candidate = if aliases {
                    if !installed {
                        continue;
                    }
                    library(alias, base)?
                } else if installed {
                    if parts.len() == 1 && matches!(parts[0].as_str(), "lib" | "main") {
                        continue;
                    }
                    in_directory(base)?
                } else {
                    match in_directory(base)? {
                        Some(candidate) => Some(candidate),
                        None => library(alias, base)?,
                    }
                };
                if let Some(candidate) = candidate {
                    if let Some((other, previous)) = &found
                        && *previous != candidate
                    {
                        return Err(format!(
                            "ambiguous module {} from dependencies {other} and {alias}",
                            parts.join(".")
                        ));
                    }
                    found = Some((alias, candidate));
                }
            }
            if found.is_some() {
                break;
            }
        }
    }
    Ok(found.map(|(_, candidate)| candidate))
}

/// Resolve an incomplete import during navigation. Does not evaluate code.
pub fn resolve_module(path: &Path, parts: &[String], overlays: &Overlays) -> Option<PathBuf> {
    let path = canonical(path);
    let project = Packages::default().project(&path, overlays).ok()?;
    let candidate = find_module(&path, parts, project.as_ref(), overlays).ok()??;
    candidate.source.or(candidate.interface)
}

pub fn analyze(path: &Path, overlays: &Overlays) -> Result<Analysis, Problem> {
    let path = canonical(path);
    let mut graph = Graph::new(overlays, None);
    graph.entry(&path)?;
    Ok(graph.finish())
}

/// Check a project as one graph so diamond imports and repeated roots are
/// checked once. Failure of one root must not hide diagnostics from others.
pub fn analyze_many(paths: &[PathBuf], overlays: &Overlays) -> Analysis {
    analyze_batch(paths, overlays, None)
}

impl AnalysisCache {
    pub fn analyze_many(&mut self, paths: &[PathBuf], overlays: &Overlays) -> Analysis {
        analyze_batch(paths, overlays, Some(self))
    }

    /// Analyze an append-only REPL buffer. Each failure identifies a range
    /// of root statement indices: the first ran but did not publish a name,
    /// and the rest never ran. Keep its original syntax and import graph for
    /// the caller's prefix check, source offsets and escaped callbacks.
    pub fn analyze_repl(
        &mut self,
        file: &Path,
        source: String,
        failures: &[std::ops::Range<usize>],
    ) -> Analysis {
        let path = canonical(file);
        let overlays = Overlays::from([(path.clone(), source)]);
        let mut graph = Graph::new(&overlays, Some(self));
        if let Err(problem) = graph.visit_root(&path, failures) {
            graph.output.problems.push(problem);
        }
        graph.finish()
    }
}

fn analyze_batch(
    paths: &[PathBuf],
    overlays: &Overlays,
    cache: Option<&mut AnalysisCache>,
) -> Analysis {
    let mut graph = Graph::new(overlays, cache);
    for path in paths {
        if let Err(problem) = graph.entry(&canonical(path)) {
            graph.output.problems.push(problem);
        }
    }
    graph.finish()
}

struct Graph<'a> {
    cache: Option<&'a mut AnalysisCache>,
    overlays: &'a Overlays,
    output: Analysis,
    packages: Packages,
    active: Vec<PathBuf>,
    exports: HashMap<PathBuf, ModuleExports>,
    interfaces: HashMap<PathBuf, Option<InterfaceProgram>>,
    validated: HashSet<(PathBuf, PathBuf)>,
}

#[derive(Clone, Copy, PartialEq)]
enum ImportKind {
    Module,
    Path,
    Wildcard,
}

struct Imports<'a> {
    source: &'a Path,
    project: Option<&'a Project>,
    modules: HashMap<String, ModuleExports>,
    interfaces: HashMap<String, InterfaceProgram>,
}

impl<'a> Graph<'a> {
    fn finish(mut self) -> Analysis {
        // Keep traversal order while coalescing identical package and
        // interface diagnostics reached from more than one entry point.
        let mut seen = HashSet::new();
        self.output
            .problems
            .retain(|p| seen.insert((p.path.clone(), p.span.clone(), p.message.clone())));
        self.output
    }

    fn new(overlays: &'a Overlays, cache: Option<&'a mut AnalysisCache>) -> Self {
        Self {
            overlays,
            cache,
            output: Analysis::default(),
            packages: Packages::default(),
            active: Vec::new(),
            exports: HashMap::new(),
            interfaces: HashMap::new(),
            validated: HashSet::new(),
        }
    }

    fn entry(&mut self, path: &Path) -> Result<(), Problem> {
        if path.extension().is_some_and(|e| e == "ui") {
            self.packages.project(path, self.overlays)?;
            self.interface(path)?;
            let source = path.with_extension("u");
            if source.is_file() || self.overlays.contains_key(&source) {
                self.visit(&canonical(&source))?;
            }
        } else {
            self.visit(path)?;
        }
        Ok(())
    }

    fn interface(&mut self, path: &Path) -> Result<Option<InterfaceProgram>, Problem> {
        if let Some(value) = self.interfaces.get(path) {
            return Ok(value.clone());
        }
        let text = read(path, self.overlays)?;
        let parsed = Cache::parse(
            self.cache.as_mut().map(|cache| &mut cache.interfaces),
            path,
            &text,
            parse_interface,
        );
        let valid = parsed.problems.is_empty();
        self.output.problems.extend(parsed.problems);
        if parsed.failed {
            self.output.parse_failures.insert(path.to_owned());
        }
        let value = parsed.value;
        if let Some(interface) = &value {
            self.output
                .interface_programs
                .insert(path.to_owned(), interface.clone());
        }
        self.output.sources.insert(path.to_owned(), text);
        // Keep invalid declarations visible to the editor. Using them for
        // conformance or imports can create unrelated follow-on diagnostics.
        let value = value.filter(|_| valid);
        self.interfaces.insert(path.to_owned(), value.clone());
        Ok(value)
    }

    fn visit(&mut self, path: &Path) -> Result<ModuleExports, Problem> {
        self.visit_root(path, &[])
    }

    fn visit_root(
        &mut self,
        path: &Path,
        failures: &[std::ops::Range<usize>],
    ) -> Result<ModuleExports, Problem> {
        if let Some(exports) = self.exports.get(path) {
            return Ok(exports.clone());
        }
        let project = self.packages.project(path, self.overlays)?;
        let text = read(path, self.overlays)?;
        let name = path.display().to_string();
        let parsed = Cache::parse(
            self.cache.as_mut().map(|cache| &mut cache.sources),
            path,
            &text,
            parse_program,
        );
        self.output.problems.extend(parsed.problems);
        if parsed.failed {
            self.output.parse_failures.insert(path.to_owned());
        }
        let mut program = parsed.value;
        self.active.push(path.to_owned());
        let mut imports = Imports {
            source: path,
            project: project.as_ref(),
            modules: HashMap::new(),
            interfaces: HashMap::new(),
        };
        for statement in u_syntax::statements(&program) {
            match statement {
                Stmt::Use { tree, span, .. } => self.use_tree(&mut imports, tree, span),
                Stmt::Mod { paths, span, .. } => {
                    for parts in paths {
                        self.import(&mut imports, parts, ImportKind::Module, span);
                    }
                }
                _ => {}
            }
        }
        self.active.pop();
        let mut interfaces: Vec<_> = imports.interfaces.into_values().collect();
        interfaces.sort_by(|a, b| a.module.cmp(&b.module));
        // Only the checker needs the extra lexical scopes. Never mutate
        // the cached parse or send the synthetic blocks for execution.
        let mut saved = Vec::new();
        for range in failures.iter().rev() {
            let Some(item) = program
                .items
                .get(range.clone())
                .and_then(|items| items.first())
            else {
                continue;
            };
            let scoped = match item {
                Stmt::Expr(_) | Stmt::UnpackAssign { .. } => item.clone(),
                Stmt::Let { span, .. }
                | Stmt::Unpack { span, .. }
                | Stmt::Use { span, .. }
                | Stmt::Def { span, .. }
                | Stmt::Class { span, .. } => Stmt::Expr(Expr {
                    span: span.clone(),
                    kind: ExprKind::Block(vec![item.clone()]),
                }),
                _ => continue,
            };
            let original = program
                .items
                .splice(range.clone(), [scoped])
                .collect::<Vec<_>>();
            saved.push((range.start, original));
        }
        let analysis =
            u_types::analyze(&program, name, text.clone(), &interfaces, &imports.modules);
        for (index, original) in saved.into_iter().rev() {
            program.items.splice(index..=index, original);
        }
        for error in analysis.errors {
            let offset = error.span.offset();
            self.output.problems.push(Problem {
                path: path.to_owned(),
                span: offset..offset + error.span.len(),
                message: error.message,
            });
        }
        self.output
            .expr_types
            .insert(path.to_owned(), analysis.expr_types);
        if !analysis.preferred_names.is_empty() {
            self.output
                .preferred_names
                .insert(path.to_owned(), analysis.preferred_names);
        }
        self.output
            .callable_types
            .insert(path.to_owned(), analysis.callable_types);
        self.output
            .argument_types
            .insert(path.to_owned(), analysis.argument_types);
        self.output
            .call_contracts
            .insert(path.to_owned(), analysis.call_contracts);
        self.output.sources.insert(path.to_owned(), text);
        self.output.programs.insert(path.to_owned(), program);
        let sibling = path.with_extension("ui");
        if sibling.is_file() || self.overlays.contains_key(&sibling) {
            self.validate(path, &canonical(&sibling), &analysis.exports)?;
        }
        self.exports
            .insert(path.to_owned(), analysis.exports.clone());
        Ok(analysis.exports)
    }

    fn validate(
        &mut self,
        source: &Path,
        file: &Path,
        exports: &ModuleExports,
    ) -> Result<(), Problem> {
        if self.validated.insert((source.to_owned(), file.to_owned()))
            && let Some(interface) = self.interface(file)?
            && let Err((span, message)) = exports.validate_interface_spanned(&interface)
        {
            self.output.problems.push(Problem {
                path: file.to_owned(),
                span,
                message,
            });
        }
        Ok(())
    }

    fn use_tree(&mut self, imports: &mut Imports<'_>, tree: &UseTree, span: &Span) {
        match tree {
            UseTree::Path { path, .. } => self.import(imports, path, ImportKind::Path, span),
            UseTree::Wildcard { path } => self.import(imports, path, ImportKind::Wildcard, span),
            UseTree::Group { items, .. } => {
                for item in items {
                    self.use_tree(imports, item, span);
                }
            }
        }
    }

    fn import(
        &mut self,
        imports: &mut Imports<'_>,
        parts: &[String],
        kind: ImportKind,
        span: &Span,
    ) {
        if let Err(problem) = self.load(imports, parts, kind, span) {
            self.output.problems.push(problem);
        } else if kind == ImportKind::Wildcard
            && let Some(interface) = imports.interfaces.get(&parts.join("."))
        {
            // Use exactly the declarations seen by import_tree, including
            // an empty interface and the bundled Python support module.
            // Overloaded functions still require just one attribute read.
            use u_syntax::InterfaceItem::*;
            let mut names = interface
                .items
                .iter()
                .map(|item| match item {
                    Function { name, .. } | Class { name, .. } | Value { name, .. } => name.clone(),
                })
                .collect::<Vec<_>>();
            names.sort_unstable();
            names.dedup();
            self.output
                .wildcard_exports
                .insert((imports.source.to_owned(), parts.to_vec()), names);
        }
    }

    fn load(
        &mut self,
        imports: &mut Imports<'_>,
        parts: &[String],
        kind: ImportKind,
        span: &Span,
    ) -> Result<(), Problem> {
        let importer = imports.source;
        let problem = |message: String| Problem {
            path: importer.to_owned(),
            span: span.clone(),
            message,
        };
        let find = |parts: &[String]| {
            find_module(importer, parts, imports.project, self.overlays).map_err(problem)
        };
        // A dotted name first selects a public member of a U module.
        // Otherwise try the entire path as a submodule, then a foreign member.
        let (parts, candidate) = if kind == ImportKind::Path && parts.len() > 1 {
            let prefix = &parts[..parts.len() - 1];
            match find(prefix)? {
                Some(c) if c.source.is_some() => (prefix, Some(c)),
                parent => match find(parts)? {
                    Some(c) => (parts, Some(c)),
                    None if parent.is_some() || prefix == ["python"] => (prefix, parent),
                    None => (parts, None),
                },
            }
        } else {
            (parts, find(parts)?)
        };
        let name = parts.join(".");
        let key = (importer.to_owned(), parts.to_vec());
        let Candidate {
            source,
            interface,
            library,
        } = candidate.unwrap_or(Candidate {
            source: None,
            interface: None,
            library: false,
        });
        // The alias belongs to the importer. The declaring package's
        // src/lib.ui still describes the physical module named "lib".
        let owner: &[String] = if library { &["lib".into()] } else { parts };
        if let Some(file) = &interface {
            self.output.interfaces.insert(key.clone(), file.clone());
        }
        if let Some(source) = source {
            self.output.paths.insert(key, source.clone());
            if let Some(i) = self.active.iter().position(|p| p == &source) {
                let chain = self.active[i..]
                    .iter()
                    .chain([&source])
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Err(problem(format!("cyclic module import: {chain}")));
            }
            if self.active.len() >= 64 {
                return Err(problem("module nesting exceeds 64 levels".into()));
            }
            let exports = self.visit(&source)?;
            if let Some(file) = interface {
                self.validate(&source, &file, &exports)?;
                self.check_owner(&file, owner)?;
            }
            imports.modules.insert(name, exports);
        } else if kind == ImportKind::Module {
            // The checker diagnoses every missing U module declaration.
            return Ok(());
        } else if let Some(file) = interface {
            self.check_owner(&file, owner)?;
            if let Some(mut interface) = self.interface(&file)? {
                interface.module = parts.to_vec();
                imports.interfaces.insert(name, interface);
            }
        } else if name == "python" {
            let interface = u_syntax::parse_interface(
                "python.ui",
                include_str!("../../../stdlib/python/python.ui"),
            )
            .map_err(|err| problem(err.message))?;
            imports.interfaces.insert(name, interface);
        }
        Ok(())
    }

    fn check_owner(&mut self, path: &Path, parts: &[String]) -> Result<(), Problem> {
        if let Some(interface) = self.interface(path)?
            && !interface.module.ends_with(parts)
        {
            self.output.problems.push(Problem {
                path: path.to_owned(),
                span: interface.module_span,
                message: format!(
                    "expected module {}, found {}",
                    parts.join("."),
                    interface.module.join(".")
                ),
            });
        }
        Ok(())
    }
}
