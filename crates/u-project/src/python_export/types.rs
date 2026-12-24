//! Convert checked U types into Python stub expressions. Type spellings
//! always go through the U grammar. Only explicit, non-U imports can
//! introduce foreign names. Nothing here resolves a Python module.
use super::{bindable, public_name};
use crate::Analysis;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};
use u_syntax::{EnumVariantKind, Expr, InterfaceItem, Program, Span, Stmt, UseTree};
use u_types::Type;

pub(super) struct Types<'a> {
    inferred: HashMap<Span, &'a Type>,
    callbacks: BTreeMap<String, String>,
    names: Names<'a>,
    helpers: Helpers,
    members: HashSet<String>,
    typing: String,
    builtins: String,
    runtime: String,
    iterable: Option<String>,
    hosts: BTreeMap<String, String>,
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    params: &'a [String],
    erased: &'a [&'a str],
    inferred: bool,
}

#[derive(Default)]
struct Names<'a> {
    // None marks a private, replaced, or unrepresentable declaration.
    local: HashMap<&'a str, Option<&'a [String]>>,
    // Public analysis strips owner IDs. Don't identify an inferred name
    // with a local declaration if another U owner could have supplied it.
    other: HashSet<&'a str>,
    native: HashSet<String>,
    // Aliases live in U source; opaque inferred types use canonical paths.
    aliases: HashMap<&'a str, String>,
    paths: HashSet<String>,
    // Host interface instances can also appear as unqualified names.
    owners: HashMap<&'a str, Option<String>>,
}

impl super::Writer<'_> {
    // A descriptor helper lives at module scope. Its own class name and
    // generic parameters are visible even when a field shares that name.
    pub(super) fn module_scope<T>(&mut self, render: impl FnOnce(&mut Self) -> T) -> T {
        let members = std::mem::take(&mut self.types.members);
        let result = render(self);
        self.types.members = members;
        result
    }
}

impl<'a> Types<'a> {
    pub(super) fn new(graph: &'a Analysis, path: &'a Path, program: &'a Program) -> Self {
        let inferred = graph
            .expr_types
            .get(path)
            .into_iter()
            .chain(graph.callable_types.get(path))
            .flatten()
            .map(|(span, ty)| (span.clone(), ty))
            .collect();
        let mut names = Names::default();
        let mut reserved = HashSet::new();
        names.dependencies(graph, path);
        for stmt in &program.items {
            match stmt {
                Stmt::Class {
                    name,
                    type_params,
                    public,
                    decorators,
                    ..
                }
                | Stmt::Interface {
                    name,
                    type_params,
                    public,
                    decorators,
                    ..
                }
                | Stmt::Enum {
                    name,
                    type_params,
                    public,
                    decorators,
                    ..
                } => {
                    let visible =
                        *public && decorators.is_empty() && public_name(name) && bindable(name);
                    names
                        .local
                        .insert(name, visible.then_some(type_params.as_slice()));
                }
                Stmt::Use { tree, .. } => names.add_use(graph, path, tree),
                _ => {}
            }
        }
        // A class member or PEP 695 parameter can shadow an import even
        // when its spelling never appears as a top-level exported name.
        let mut declared = HashSet::new();
        for stmt in u_syntax::statements(program) {
            reserve(&mut reserved, stmt);
            if let Some(name) = nominal(stmt)
                && (!names.local.contains_key(name) || !declared.insert(name))
            {
                names.other.insert(name);
            }
        }
        let mut helpers = Helpers::default();
        helpers.used.extend(reserved.into_iter().map(str::to_owned));
        Self {
            inferred,
            callbacks: BTreeMap::new(),
            names,
            typing: helpers.fresh("_u_typing"),
            builtins: helpers.fresh("_u_builtins"),
            runtime: helpers.fresh("_u_runtime"),
            helpers,
            members: HashSet::new(),
            iterable: None,
            hosts: BTreeMap::new(),
        }
    }

    // Class-scope annotations can resolve to a field or method that
    // shadows a module-level type, even for a previously valid spelling.
    pub(super) fn enter_members(&mut self, members: &[String]) {
        self.members.clear();
        self.members.extend(members.iter().cloned());
    }

    pub(super) fn leave_members(&mut self) {
        self.members.clear();
    }

    pub(super) fn private(&mut self, preferred: &str) -> String {
        self.helpers.fresh(preferred)
    }

    pub(super) fn typing(&self) -> &str {
        &self.typing
    }
    pub(super) fn builtins(&self) -> &str {
        &self.builtins
    }
    pub(super) fn runtime(&self) -> &str {
        &self.runtime
    }

    // U's Iterable<T> requires an implementation of iter(). The Python
    // bridge also supplies __iter__ on those instances. Merely being
    // iterable in Python does not satisfy a U parameter at the boundary.
    pub(super) fn iterable_protocol(&self) -> Option<String> {
        let name = self.iterable.as_ref()?;
        let typing = self.typing();
        Some(format!(
            "class {name}[Item]({typing}.Protocol):\n    def iter(self) -> {typing}.Iterator[Item]: ...\n    def __iter__(self) -> {typing}.Iterator[Item]: ..."
        ))
    }

    /// typing.Callable can only express fixed positional signatures.
    /// Reuse a protocol per distinct Python signature for inferred functions
    /// so stored callbacks keep labels, defaults and variadic parameters.
    pub(super) fn callback_protocols(&self) -> impl Iterator<Item = String> {
        self.callbacks.iter().map(|(signature, name)| {
            format!("class {name}({}.Protocol):\n    {signature}", self.typing)
        })
    }

    pub(super) fn imports(&self) -> String {
        let mut header = format!(
            "import builtins as {}\nimport typing as {}\nimport ulang as {}\n",
            self.builtins, self.typing, self.runtime
        );
        for (module, alias) in &self.hosts {
            header.push_str(&format!("import {module} as {alias}\n"));
        }
        header
    }

    fn any(&self) -> String {
        format!("{}.Any", self.typing)
    }

    pub(super) fn annotation(&mut self, text: &str, scope: &[String]) -> String {
        self.result(text, scope, &[])
    }

    /// A type parameter absent from the emitted inputs cannot be bound by
    /// a Python caller. Erase just those references, including nested ones.
    pub(super) fn result(&mut self, text: &str, scope: &[String], erased: &[&str]) -> String {
        self.render(
            &u_types::parse_type(text),
            Scope {
                params: scope,
                erased,
                inferred: false,
            },
        )
    }

    pub(super) fn inferred(&mut self, value: &Expr, scope: &[String]) -> String {
        match self.inferred.get(&value.span).copied() {
            Some(ty) => self.render(
                ty,
                Scope {
                    params: scope,
                    erased: &[],
                    inferred: true,
                },
            ),
            None => self.any(),
        }
    }

    fn render(&mut self, ty: &Type, scope: Scope<'_>) -> String {
        match ty {
            Type::Int => format!("{}.int", self.builtins),
            Type::Float => format!("{}.float", self.builtins),
            Type::Str => format!("{}.str", self.builtins),
            Type::Bool => format!("{}.bool", self.builtins),
            Type::Unit => "None".into(),
            Type::Never => format!("{}.Never", self.typing),
            Type::Array(item) => {
                let item = self.render(item, scope);
                format!("{}.list[{item}]", self.builtins)
            }
            Type::Dict(key, value) => {
                let key = self.render(key, scope);
                let value = self.render(value, scope);
                format!("{}.dict[{key}, {value}]", self.builtins)
            }
            Type::Iterator(item) => {
                let item = self.render(item, scope);
                format!("{}.Iterator[{item}]", self.typing)
            }
            Type::Tuple(items) if items.is_empty() => "None".into(),
            Type::Tuple(items) => {
                let fields = self.fields(items, scope);
                format!("{}.tuple[{fields}]", self.builtins)
            }
            Type::Callable(call) => {
                let Type::Function { params, result } = call.signature() else {
                    return self.any();
                };
                // A reserved label can still be supplied by **kwargs. A
                // synthetic keyword here would incorrectly authorize it.
                if !call.is_ordinary() || params.iter().any(|(n, _)| !bindable(n)) {
                    let result = self.render(result, scope);
                    return format!("{}.Callable[..., {result}]", self.typing);
                }
                let type_params = call.type_parameters();
                let inputs = Scope {
                    params: type_params,
                    erased: &[],
                    inferred: true,
                };
                let mut receiver = "self".to_owned();
                while params.iter().any(|(label, _)| label == &receiver) {
                    receiver.push('_');
                }
                let args = params.iter().enumerate().map(|(i, (label, ty))| {
                    let spec = call.parameter_specs().get(i).copied().unwrap_or_default();
                    (label.as_str(), self.render(ty, inputs), spec)
                });
                let (fields, generic, erased) =
                    super::arguments(args, Some(&receiver), type_params);
                let output = self.render(
                    result,
                    Scope {
                        erased: &erased,
                        ..inputs
                    },
                );
                let signature = format!("def __call__{generic}({fields}) -> {output}: ...");
                self.callbacks
                    .entry(signature)
                    .or_insert_with(|| self.helpers.fresh("_u_Callback"))
                    .clone()
            }
            Type::Function { params, result } => {
                let args = params
                    .iter()
                    .map(|(_, ty)| self.render(ty, scope))
                    .collect::<Vec<_>>()
                    .join(", ");
                let result = self.render(result, scope);
                format!("{}.Callable[[{args}], {result}]", self.typing)
            }
            Type::Union(items) => {
                let mut seen = HashSet::new();
                let members = items
                    .iter()
                    .map(|item| self.render(item, scope))
                    .filter(|s| seen.insert(s.clone()))
                    .collect::<Vec<_>>();
                match members.as_slice() {
                    [] => self.any(),
                    [one] => one.clone(),
                    _ => format!("{}.Union[{}]", self.typing, members.join(", ")),
                }
            }
            Type::Generic(name)
                if bindable(name)
                    && scope.params.contains(name)
                    && !self.members.contains(name)
                    && !scope.erased.contains(&name.as_str()) =>
            {
                name.clone()
            }
            Type::Named(name) => self.named(name, &[], scope),
            Type::Applied(name, args) => self.named(name, args, scope),
            // Declaration proxies are not Python type objects. U references
            // require explicit dereferencing before crossing the bridge.
            Type::Object(_)
            | Type::Module(_)
            | Type::Ref(_)
            | Type::Any
            | Type::TooComplex
            | Type::Generic(_) => self.any(),
        }
    }

    fn fields(&mut self, items: &[Type], scope: Scope<'_>) -> String {
        items
            .iter()
            .map(|item| self.render(item, scope))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn named(&mut self, name: &str, args: &[Type], scope: Scope<'_>) -> String {
        if scope.erased.contains(&name) {
            return self.any();
        }
        if scope.params.iter().any(|param| param == name) {
            return if !scope.inferred
                && args.is_empty()
                && bindable(name)
                && !self.members.contains(name)
            {
                name.to_owned()
            } else {
                self.any()
            };
        }
        if scope.inferred && self.names.other.contains(name) {
            return self.any();
        }
        if let Some(local) = self.names.local.get(name).copied() {
            if self.members.contains(name)
                || (scope.inferred && self.names.owners.contains_key(name))
            {
                return self.any();
            }
            let Some(params) = local else {
                return self.any();
            };
            if !args.is_empty() && args.len() != params.len() {
                return self.any();
            }
            // Render only representable parameters, retaining the original
            // positions when just part of a generic list was exportable.
            let fields = params
                .iter()
                .enumerate()
                .filter(|(_, param)| bindable(param))
                .map(|(i, _)| match args.get(i) {
                    Some(arg) => self.render(arg, scope),
                    None => self.any(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            return specialize(name, &fields);
        }
        if name == "Iterable"
            && args.len() == 1
            && !self.names.owners.contains_key(name)
            && !self.names.aliases.contains_key(name)
        {
            let item = self.render(&args[0], scope);
            let protocol = self
                .iterable
                .get_or_insert_with(|| self.helpers.fresh("_u_Iterable"));
            return format!("{protocol}[{item}]");
        }
        let Some((module, member)) = self.names.host(name, scope.inferred) else {
            return self.any();
        };
        let alias = match module.as_str() {
            "typing" => &self.typing,
            "builtins" => &self.builtins,
            "ulang" => &self.runtime,
            _ => self
                .hosts
                .entry(module)
                .or_insert_with(|| self.helpers.fresh("_u_host")),
        };
        let base = format!("{alias}.{member}");
        specialize(&base, &self.fields(args, scope))
    }
}

fn specialize(base: &str, args: &str) -> String {
    if args.is_empty() {
        base.to_owned()
    } else {
        format!("{base}[{args}]")
    }
}

fn nominal(stmt: &Stmt) -> Option<&str> {
    match stmt {
        Stmt::Class { name, .. } | Stmt::Enum { name, .. } | Stmt::Interface { name, .. } => {
            Some(name)
        }
        _ => None,
    }
}

impl<'a> Names<'a> {
    // A dependency can return an instance defined in one of its own
    // dependencies. Ignore unrelated roots of a multi-file analysis.
    fn dependencies(&mut self, graph: &'a Analysis, path: &'a Path) {
        let mut edges: HashMap<&Path, Vec<&Path>> = HashMap::new();
        for ((from, parts), target) in &graph.paths {
            if from == path {
                self.native.insert(parts.join("."));
            }
            edges.entry(from).or_default().push(target);
        }
        let mut visited = HashSet::from([path]);
        let mut stack = vec![path];
        while let Some(file) = stack.pop() {
            for target in edges.remove(file).unwrap_or_default() {
                if visited.insert(target)
                    && let Some(module) = graph.programs.get(target)
                {
                    self.other
                        .extend(u_syntax::statements(module).into_iter().filter_map(nominal));
                    stack.push(target);
                }
            }
        }
    }

    fn add_use(&mut self, graph: &'a Analysis, from: &Path, tree: &'a UseTree) {
        let (parts, alias) = match tree {
            UseTree::Group { items, .. } => {
                for item in items {
                    self.add_use(graph, from, item);
                }
                return;
            }
            UseTree::Path { path, alias } => (path, alias.as_ref().or_else(|| path.last())),
            UseTree::Wildcard { path } => (path, None),
        };
        let path = parts.join(".");
        if !self.python_path(&path) {
            // A U type imported under an alias shadows any implicit host
            // type of the same name. Wildcards can shadow those names too.
            if let Some(alias) = alias {
                self.local.entry(alias).or_insert(None);
            } else if let Some(module) = graph
                .paths
                .get(&(from.to_owned(), parts.clone()))
                .and_then(|path| graph.programs.get(path))
            {
                for item in &module.items {
                    if let Stmt::Class {
                        public: true, name, ..
                    }
                    | Stmt::Enum {
                        public: true, name, ..
                    }
                    | Stmt::Interface {
                        public: true, name, ..
                    } = item
                    {
                        self.local.entry(name).or_insert(None);
                    }
                }
            }
            return;
        }
        if let Some(alias) = alias {
            self.aliases.insert(alias, path.clone());
            self.paths.insert(path);
        }
        // A member import may have selected its enclosing module's .ui.
        let interface = |parts: &[String]| {
            graph
                .interfaces
                .get(&(from.to_owned(), parts.to_vec()))
                .and_then(|file| graph.interface_programs.get(file))
        };
        let owner = if let Some(ui) = interface(parts) {
            Some((parts.as_slice(), ui))
        } else if alias.is_some() && parts.len() > 1 {
            let parent = &parts[..parts.len() - 1];
            interface(parent).map(|ui| (parent, ui))
        } else {
            None
        };
        if let Some((module, ui)) = owner {
            let module = module.join(".");
            for item in &ui.items {
                if let InterfaceItem::Class { name, .. } = item {
                    self.owners
                        .entry(name)
                        .and_modify(|old| {
                            if old.as_ref() != Some(&module) {
                                *old = None;
                            }
                        })
                        .or_insert_with(|| Some(module.clone()));
                }
            }
        }
    }

    fn python_path(&self, path: &str) -> bool {
        path.split('.').all(bindable)
            && !self.native.contains(path)
            && !path
                .match_indices('.')
                .any(|(i, _)| self.native.contains(&path[..i]))
    }

    fn host(&self, name: &str, inferred: bool) -> Option<(String, String)> {
        let (module, member) = if inferred && name.contains('.') {
            // Opaque host types already carry their canonical name. Accept
            // only paths rooted in an explicit import of this source file.
            if self.paths.contains(name) {
                name.rsplit_once('.')?
            } else {
                let (i, _) = name
                    .rmatch_indices('.')
                    .find(|(i, _)| self.paths.contains(&name[..*i]))?;
                (&name[..i], &name[i + 1..])
            }
        } else if !inferred && let Some((root, tail)) = name.split_once('.') {
            (self.aliases.get(root)?.as_str(), tail)
        } else if !inferred && let Some(path) = self.aliases.get(name) {
            path.rsplit_once('.')?
        } else {
            (self.owners.get(name)?.as_deref()?, name)
        };
        if !self.python_path(&format!("{module}.{member}")) || !member.split('.').all(public_name) {
            return None;
        }
        Some((module.to_owned(), member.to_owned()))
    }
}

#[derive(Default)]
struct Helpers {
    used: HashSet<String>,
    serials: HashMap<String, usize>,
}

impl Helpers {
    fn fresh(&mut self, stem: &str) -> String {
        let stem = if bindable(stem) && stem.starts_with('_') {
            stem
        } else {
            "_u_private"
        };
        let serial = self.serials.entry(stem.to_owned()).or_default();
        loop {
            *serial += 1;
            let alias = if *serial == 1 {
                stem.to_owned()
            } else {
                format!("{stem}_{serial}")
            };
            if self.used.insert(alias.clone()) {
                return alias;
            }
        }
    }
}

fn reserve<'a>(used: &mut HashSet<&'a str>, stmt: &'a Stmt) {
    match stmt {
        Stmt::Let { name, .. } => {
            used.insert(name);
        }
        Stmt::Def {
            name,
            type_params,
            params,
            ..
        } => {
            used.insert(name);
            used.extend(type_params.iter().map(String::as_str));
            used.extend(params.iter().map(|param| param.name.as_str()));
        }
        Stmt::Class {
            name, type_params, ..
        } => {
            used.insert(name);
            used.extend(type_params.iter().map(String::as_str));
        }
        Stmt::Enum {
            name,
            type_params,
            variants,
            ..
        } => {
            used.insert(name);
            used.extend(type_params.iter().map(String::as_str));
            for variant in variants {
                used.insert(&variant.name);
                if let EnumVariantKind::Fields(fields) = &variant.kind {
                    used.extend(fields.iter().map(|(field, _)| field.as_str()));
                }
            }
        }
        Stmt::Interface {
            name,
            type_params,
            methods,
            ..
        } => {
            used.insert(name);
            used.extend(type_params.iter().map(String::as_str));
            for method in methods {
                used.insert(&method.name);
                used.extend(method.type_params.iter().map(String::as_str));
                used.extend(method.params.iter().map(|(arg, _)| arg.as_str()));
            }
        }
        Stmt::Mod { paths, .. } => {
            used.extend(
                paths
                    .iter()
                    .filter_map(|path| path.last().map(String::as_str)),
            );
        }
        Stmt::Impl {
            callable: Some(call),
            ..
        } => used.extend(call.params.iter().map(|p| p.name.as_str())),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn checked(source: &str, files: &[(&str, &str)]) -> (Analysis, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("main.u");
        let mut overlays = crate::Overlays::from([(path.clone(), source.to_owned())]);
        for (file, text) in files {
            overlays.insert(root.join(file), (*text).to_owned());
        }
        let graph = crate::analyze(&path, &overlays).unwrap();
        assert!(graph.problems.is_empty(), "{:?}", graph.problems);
        (graph, path)
    }

    fn init<'a>(program: &'a Program, wanted: &str) -> &'a Expr {
        program
            .items
            .iter()
            .find_map(|stmt| match stmt {
                Stmt::Let { name, value, .. } if name == wanted => Some(value),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn containers_callbacks_and_generic_references_are_structured_types() {
        let graph = Analysis::default();
        let program = Program::default();
        let mut types = Types::new(&graph, Path::new("mod.u"), &program);
        let scope = ["T".to_owned(), "from".to_owned()];
        for (source, expected) in [
            ("()", "None"),
            ("(int,)", "_u_builtins.tuple[_u_builtins.int]"),
            (
                "(float,str,bool)",
                "_u_builtins.tuple[_u_builtins.float, _u_builtins.str, _u_builtins.bool]",
            ),
            (
                "Dict<str,Array<T>>",
                "_u_builtins.dict[_u_builtins.str, _u_builtins.list[T]]",
            ),
            (
                "[dict<int,any>]",
                "_u_builtins.list[_u_builtins.dict[_u_builtins.int, _u_typing.Any]]",
            ),
            ("Iterator<T>", "_u_typing.Iterator[T]"),
            ("Iterable<T>", "_u_Iterable[T]"),
            (
                "fn(T, [int])->T",
                "_u_typing.Callable[[T, _u_builtins.list[_u_builtins.int]], T]",
            ),
            ("fn()", "_u_typing.Callable[[], None]"),
            ("from", "_u_typing.Any"),
            ("&int", "_u_typing.Any"),
            ("Option<float>", "_u_typing.Any"),
            ("int; import bad", "_u_typing.Any"),
        ] {
            assert_eq!(types.annotation(source, &scope), expected, "{source}");
        }
        assert_eq!(types.annotation("T", &[]), "_u_typing.Any");
        assert_eq!(
            types.imports(),
            "import builtins as _u_builtins\nimport typing as _u_typing\nimport ulang as _u_runtime\n"
        );
    }

    #[test]
    fn iterable_protocol_is_lazy_and_respects_explicit_imports_and_local_types() {
        let graph = Analysis::default();
        for (source, expected) in [
            ("use typing.Iterable", "_u_typing.Iterable[_u_builtins.int]"),
            (
                "use external.Sequence as Iterable",
                "_u_host.Sequence[_u_builtins.int]",
            ),
            ("pub class Iterable<T> {}", "Iterable[_u_builtins.int]"),
            ("class Iterable<T> {}", "_u_typing.Any"),
        ] {
            let program = u_syntax::parse("exports.u", source).unwrap();
            let mut types = Types::new(&graph, Path::new("exports.u"), &program);
            assert_eq!(types.annotation("Iterable<int>", &[]), expected, "{source}");
            assert_eq!(types.iterable_protocol(), None);
        }

        let program = u_syntax::parse(
            "exports.u",
            "use typing.Iterable as Foreign; pub class Source<_u_Iterable> { let _u_Iterable_2=1 }",
        )
        .unwrap();
        let mut types = Types::new(&graph, Path::new("exports.u"), &program);
        assert_eq!(
            types.annotation("Foreign<str>", &[]),
            "_u_typing.Iterable[_u_builtins.str]"
        );
        assert_eq!(
            types.annotation("Iterator<int>", &[]),
            "_u_typing.Iterator[_u_builtins.int]"
        );
        assert_eq!(types.iterable_protocol(), None);
        assert_eq!(
            types.annotation("Iterable<Iterable<int>>", &[]),
            "_u_Iterable_3[_u_Iterable_3[_u_builtins.int]]"
        );
        let protocol = types.iterable_protocol().unwrap();
        assert!(protocol.contains("class _u_Iterable_3[Item](_u_typing.Protocol):"));
        assert!(protocol.contains("def iter(self) -> _u_typing.Iterator[Item]: ..."));
        assert!(protocol.contains("def __iter__(self) -> _u_typing.Iterator[Item]: ..."));
    }

    #[test]
    fn iterable_results_and_aliases_share_one_private_protocol() {
        let (graph, path) = checked(
            r#"
class Hidden {}
impl Iterable<int> for Hidden { fn iter()->Iterator<int>:range(3) }
pub class Source:Hidden {}
pub fn source()->Iterable<int>:Source()
pub fn consume(items:Iterable<int>)->int:sum(items)
pub let same=consume
pub let items=source()
"#,
            &[],
        );
        let text = super::super::render(&graph, &path).unwrap();
        assert_eq!(text.matches("class _u_Iterable[").count(), 1, "{text}");
        for expected in [
            "def iter(self) -> _u_typing.Iterator[_u_builtins.int]",
            "def __iter__(self) -> _u_typing.Iterator[_u_builtins.int]",
            "def source() -> _u_Iterable[_u_builtins.int]",
            "def consume(items: _u_Iterable[_u_builtins.int])",
            "same = consume",
            "items: _u_Iterable[_u_builtins.int]",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
    }

    #[test]
    fn only_emitted_nominal_declarations_and_generic_positions_are_referenced() {
        let program = u_syntax::parse(
            "names.u",
            r#"
pub class Batch<from, Item> {}
pub interface Transform<T> { fn apply(x:T)->T }
pub enum Label { Yes No }
class Private {}
@replace pub class Wrapped {}
pub class from {}
pub class __hidden__ {}
"#,
        )
        .unwrap();
        let graph = Analysis::default();
        let mut types = Types::new(&graph, Path::new("names.u"), &program);
        assert_eq!(types.annotation("Batch<str, Label>", &[]), "Batch[Label]");
        assert_eq!(types.annotation("Batch", &[]), "Batch[_u_typing.Any]");
        assert_eq!(
            types.annotation("Transform<Batch<int,bool>>", &[]),
            "Transform[Batch[_u_builtins.bool]]"
        );
        for name in [
            "Private",
            "Wrapped",
            "from",
            "__hidden__",
            "Unknown",
            "Batch<int>",
        ] {
            assert_eq!(types.annotation(name, &[]), "_u_typing.Any");
        }
    }

    #[test]
    fn mangled_members_and_hidden_type_names_cannot_escape_their_scope() {
        let graph = Analysis::default();
        let program = u_syntax::parse(
            "layer.u",
            r#"
use api as source
use __internal as hidden
pub class Label {}
pub class Layer<__x,_Layer__x> {}
pub class __Secret {}
"#,
        )
        .unwrap();
        let mut types = Types::new(&graph, Path::new("layer.u"), &program);
        let params = ["__x".to_owned(), "_Layer__x".to_owned()];
        assert_eq!(
            types.annotation("Layer<int,bool>", &[]),
            "Layer[_u_builtins.bool]"
        );
        assert_eq!(types.annotation("__x", &params), "_u_typing.Any");
        assert_eq!(types.annotation("_Layer__x", &params), "_Layer__x");
        for name in ["__Secret", "source.__private", "hidden.Tensor"] {
            assert_eq!(types.annotation(name, &[]), "_u_typing.Any");
        }
        assert_eq!(types.imports().lines().count(), 3);
        types.enter_members(&["Label".into()]);
        assert_eq!(
            types.annotation("[Label]", &[]),
            "_u_builtins.list[_u_typing.Any]"
        );
        types.leave_members();
        assert_eq!(types.annotation("Label", &[]), "Label");
    }

    #[test]
    fn a_field_can_mask_its_class_type_parameter_in_python() {
        let (graph, path) = checked("pub class Generic<T> { let T = 2 fn echo(t:T)->T:t }", &[]);
        let rendered = super::super::render(&graph, &path).unwrap();
        assert!(
            rendered.contains("def echo(self, t: _u_typing.Any) -> _u_typing.Any: ..."),
            "{rendered}"
        );
        let mut types = Types::new(&graph, &path, &graph.programs[&path]);
        let params = ["T".into()];
        let scope = Scope {
            params: &params,
            erased: &[],
            inferred: true,
        };
        let ty = Type::Generic("T".into());
        types.enter_members(&params);
        assert_eq!(types.render(&ty, scope), "_u_typing.Any");
        types.leave_members();
        assert_eq!(types.render(&ty, scope), "T");
    }

    #[test]
    fn erased_parameters_apply_recursively_without_rewriting_other_names() {
        let graph = Analysis::default();
        let program = u_syntax::parse(
            "either.u",
            "use host; pub enum Either<L,R> { Left(L) Right(R) }",
        )
        .unwrap();
        let mut types = Types::new(&graph, Path::new("either.u"), &program);
        let scope = ["L".into(), "R".into(), "Row".into()];
        let either = "Either[L, _u_typing.Any]";
        assert_eq!(types.result("Either<L,R>", &scope, &["R"]), either);
        assert_eq!(
            types.result("fn(Row,host.R)->[Either<L,R>]", &scope, &["R"]),
            format!("_u_typing.Callable[[Row, _u_host.R], _u_builtins.list[{either}]]")
        );
        assert_eq!(types.annotation("Either<L,R>", &scope), "Either[L, R]");
    }

    #[test]
    fn import_aliases_avoid_members_generics_and_generated_names() {
        let program = u_syntax::parse(
            "names.u",
            r#"
use torch as t
pub let _u_runtime = 1
pub class Shape<_u_typing> {
    let _u_builtins = 2
    fn inspect(_u_typing_2: int) {}
}
pub enum ResultType { _u_host }
"#,
        )
        .unwrap();
        let graph = Analysis::default();
        let mut types = Types::new(&graph, Path::new("names.u"), &program);
        assert_eq!(types.runtime(), "_u_runtime_2");
        assert_eq!(types.typing(), "_u_typing_3");
        assert_eq!(types.builtins(), "_u_builtins_2");
        assert_eq!(types.private("_u_host_2"), "_u_host_2");
        assert_eq!(types.annotation("t.Tensor", &[]), "_u_host_3.Tensor");
        assert_eq!(types.private("_u_host_3"), "_u_host_3_2");
        assert_eq!(types.annotation("t.Tensor", &[]), "_u_host_3.Tensor");
        assert_eq!(types.imports().matches("import torch ").count(), 1);
    }

    #[test]
    fn explicit_aliases_and_inferred_opaque_owners_share_lazy_imports() {
        let (graph, path) = checked(
            r#"
use torch as t
use torch.{Tensor as Batch, nn as net}
use numpy as np
use ignored
pub fn retain(x:t.Tensor)->Batch: x
pub let sample=retain(t.tensor([3]))
pub let mix=if true: 1 else: "β"
"#,
            &[],
        );
        let program = &graph.programs[&path];
        let mut types = Types::new(&graph, &path, program);
        assert_eq!(types.imports().lines().count(), 3);
        for name in ["t.Tensor", "Batch"] {
            assert_eq!(types.annotation(name, &[]), "_u_host.Tensor");
        }
        assert_eq!(
            types.inferred(init(program, "sample"), &[]),
            "_u_host.Tensor"
        );
        assert_eq!(
            types.inferred(init(program, "mix"), &[]),
            "_u_typing.Union[_u_builtins.int, _u_builtins.str]"
        );
        assert_eq!(types.annotation("net.Module", &[]), "_u_host_2.Module");
        assert_eq!(types.annotation("np.ndarray", &[]), "_u_host_3.ndarray");
        for name in [
            "missing.Class",
            "ignored.with",
            "ignored.__class__",
            "ignored.C\nimport bad",
            "ignored.C()",
        ] {
            assert_eq!(types.annotation(name, &[]), "_u_typing.Any");
        }
        let header = types.imports();
        assert_eq!(types.imports(), header);
        assert!(header.ends_with(
            "import numpy as _u_host_3\nimport torch as _u_host\nimport torch.nn as _u_host_2\n"
        ));
        assert!(!header.contains("ignored"));
    }

    #[test]
    fn known_host_interfaces_own_unqualified_and_inferred_class_names() {
        let (graph, path) = checked(
            "use ai as a; use ai.Batch as B; pub let example = a.first()",
            &[(
                "ai.ui",
                "module ai\nclass Batch<T> {}\nfn first() -> Batch<int>",
            )],
        );
        let program = &graph.programs[&path];
        let mut types = Types::new(&graph, &path, program);
        let expected = "_u_host.Batch[_u_builtins.int]";
        for name in ["a.Batch<int>", "B<int>", "Batch<int>"] {
            assert_eq!(types.annotation(name, &[]), expected);
        }
        assert_eq!(types.inferred(init(program, "example"), &[]), expected);
        let (graph, path) = checked(
            "use a; use b; pub let first = a.make()",
            &[
                ("a.ui", "module a\nclass X {}\nfn make()->X"),
                ("b.ui", "module b\nclass X {}"),
            ],
        );
        let program = &graph.programs[&path];
        let mut types = Types::new(&graph, &path, program);
        assert_eq!(types.inferred(init(program, "first"), &[]), "_u_typing.Any");
        assert_eq!(types.annotation("a.X", &[]), "_u_host.X");
        assert_eq!(types.annotation("b.X", &[]), "_u_host_2.X");
    }

    #[test]
    fn erased_owners_do_not_leak_through_nested_or_transitive_declarations() {
        let (graph, path) = checked(
            r#"
use middle
use another.TokenKind as Batch
use ai
pub class Token {}
pub class Event {}
pub let x=middle.make()
pub let y=if true {class Event {}; Event()} else: Event()
"#,
            &[
                ("ai.ui", "module ai\nclass Batch {}"),
                (
                    "middle.u",
                    "use leaf; pub fn make()->leaf.Token: leaf.Token()",
                ),
                ("leaf.u", "pub class Token {}"),
                ("another.u", "pub class TokenKind {}"),
            ],
        );
        let program = &graph.programs[&path];
        let mut types = Types::new(&graph, &path, program);
        assert_eq!(types.inferred(init(program, "x"), &[]), "_u_typing.Any");
        assert_eq!(types.inferred(init(program, "y"), &[]), "_u_typing.Any");
        assert_eq!(types.annotation("Batch", &[]), "_u_typing.Any");
        assert_eq!(types.annotation("ai.Batch", &[]), "_u_host.Batch");
    }

    #[test]
    fn local_source_owners_are_never_treated_as_python_imports() {
        let (graph, path) = checked(
            "use helper as h; use helper.Token as Imported; pub class Token {}; pub let first=h.Token()",
            &[("helper.u", "pub class Token {}")],
        );
        let program = &graph.programs[&path];
        let mut types = Types::new(&graph, &path, program);
        assert_eq!(types.annotation("h.Token", &[]), "_u_typing.Any");
        assert_eq!(types.annotation("Imported", &[]), "_u_typing.Any");
        assert_eq!(types.inferred(init(program, "first"), &[]), "_u_typing.Any");
        assert_eq!(types.annotation("Token", &[]), "Token");
        assert!(!types.imports().contains("helper"));
    }
}
