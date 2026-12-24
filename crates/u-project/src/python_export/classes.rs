//! Static view of the nominal handles exposed by the CPython bridge.
//! A U instance receives its fields and methods through ordinary lookup.
//! Python's protocol slots exist only when the bridge installs them.
use super::*;
use slots::{SpecialMethods, descriptor};
use u_syntax::{EnumVariant, EnumVariantKind, TypeExprKind};

fn block(head: String, members: Vec<String>) -> String {
    if members.is_empty() {
        format!("{head}: ...\n")
    } else {
        format!(
            "{head}:\n    {}\n",
            members.join("\n").replace('\n', "\n    ")
        )
    }
}

fn member(name: &str) -> bool {
    // Python mangles leading double underscores in class bodies. The
    // _ulang_ prefix belongs to the bridge's slot implementations.
    public_name(name) && bindable(name) && !name.starts_with("_ulang_")
}

fn protocol(name: &str) -> bool {
    matches!(
        name,
        "__getitem__" | "__setitem__" | "__len__" | "__bool__" | "__iter__"
    ) || descriptor(name)
}

fn named_item(annotation: &str, container: &str) -> Option<String> {
    match u_syntax::parse_type_expr(annotation).ok()?.kind {
        TypeExprKind::Named(name, items) if name == container && items.len() == 1 => {
            Some(items[0].to_string())
        }
        TypeExprKind::Array(item) if container == "Array" => Some(item.to_string()),
        _ => None,
    }
}

fn enum_receiver(owner: &str, params: &[Param]) -> bool {
    params.first().is_some_and(|p| {
        matches!(
            p.kind,
            ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed
        ) && matches!(u_syntax::parse_type_expr(&p.annotation).map(|ty| ty.kind),
                Ok(TypeExprKind::Named(name, _)) if name == owner)
    })
}

fn accepts_index(params: &[Param], scope: &[String], generics: &[String]) -> bool {
    let Some((key, rest)) = params.split_first() else {
        return false;
    };
    matches!(
        key.kind,
        ParameterKind::PositionalOnly
            | ParameterKind::PositionalOrNamed
            | ParameterKind::VarPositional
    ) && (matches!(key.annotation_or_any(), "int" | "float" | "any")
        || scope.contains(&key.annotation)
        || generics.contains(&key.annotation))
        && rest.iter().all(|param| {
            param.default.is_some()
                || matches!(
                    param.kind,
                    ParameterKind::VarPositional | ParameterKind::VarKeyword
                )
        })
}

// The host synthesizes iteration only with both length and an indexing
// method accepting positional integers. They can come from different bases.
#[derive(Default)]
struct Sequence<'a> {
    sized: bool,
    indexed: Option<(&'a str, &'a [String])>,
    explicit: bool,
}

impl<'a> Sequence<'a> {
    fn observe(&mut self, item: &'a Stmt, scope: &'a [String], skip: usize) {
        match item {
            Stmt::Impl { interface, .. }
                if matches!(interface.as_str(), "Iterator" | "Iterable") =>
            {
                self.explicit = true;
            }
            Stmt::Def {
                name,
                return_type,
                params,
                type_params,
                ..
            } => match name.as_str() {
                "__iter__" => self.explicit = true,
                "__len__" => self.sized = true,
                "__getitem__" if self.indexed.is_none() => {
                    if accepts_index(&params[skip..], scope, type_params) {
                        self.indexed = Some((return_type, scope))
                    } else {
                        // A non-indexable override shadows any parent method.
                        self.explicit = true;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn needs_ancestors(&self) -> bool {
        !self.explicit && self.sized != self.indexed.is_some()
    }

    fn item(self) -> Option<(&'a str, &'a [String])> {
        self.indexed.filter(|_| self.sized && !self.explicit)
    }
}

impl Writer<'_> {
    pub(super) fn nominal(&mut self, declaration: &Stmt) -> String {
        match declaration {
            Stmt::Class {
                name, type_params, ..
            } => self.class(declaration, name, type_params),
            Stmt::Interface {
                name,
                type_params,
                methods,
                ..
            } => {
                let names: Vec<_> = methods.iter().map(|m| m.name.clone()).collect();
                self.types.enter_members(&names);
                let members = methods
                    .iter()
                    .filter(|m| member(&m.name) || protocol(&m.name))
                    .map(|m| self.interface_signature(name, m, type_params))
                    .collect();
                self.types.leave_members();
                let typing = self.types.typing();
                block(
                    format!(
                        "@{typing}.runtime_checkable\nclass {name}{}({typing}.Protocol)",
                        generics(type_params)
                    ),
                    members,
                )
            }
            Stmt::Enum {
                name,
                type_params,
                variants,
                methods,
                discriminator_type,
                ..
            } => self.enumeration(
                name,
                type_params,
                variants,
                methods,
                discriminator_type.as_deref(),
            ),
            _ => unreachable!("expected a nominal declaration"),
        }
    }

    fn property(&self, name: &str, ty: &str) -> String {
        format!(
            "@{}.property\ndef {name}(self) -> {ty}: ...",
            self.types.builtins()
        )
    }

    fn class(&mut self, declaration: &Stmt, name: &str, params: &[String]) -> String {
        let mut base = String::new();
        let mut unknown_base = false;
        let mut entries = Vec::new();
        let mut sequence = Sequence::default();
        let mut specials = SpecialMethods::default();
        let mut depth = 0;
        let mut current = declaration;
        // A public base supplies its own members and constructor. Flatten
        // local private bases so an unexported name never enters the stub.
        while let Stmt::Class {
            name: owner,
            body,
            superclass,
            ..
        } = current
        {
            let start = entries.len();
            let scope = if owner == name { params } else { &[] };
            entries.extend(body.iter().map(|item| (item, scope)));
            for item in &self.program.items {
                if let Stmt::Impl { target, body, .. } = item
                    && target == owner
                {
                    entries.push((item, scope));
                    entries.extend(body.iter().map(|item| (item, scope)));
                }
            }
            specials.layer(entries[start..].iter().map(|(item, _)| *item), depth);
            if base.is_empty() || sequence.needs_ancestors() {
                for (item, scope) in &entries[start..] {
                    sequence.observe(item, scope, 0);
                }
            }
            if !base.is_empty() {
                // Public ancestors already supply these declarations.
                entries.truncate(start);
            }
            let Some(parent) = superclass else { break };
            let local = self.program.items.iter().find(|item| {
                matches!(item, Stmt::Class {name, decorators, ..} if name == parent && decorators.is_empty())
            });
            let Some(inherited @ Stmt::Class { public, .. }) = local else {
                unknown_base = base.is_empty();
                break;
            };
            if *public && public_name(parent) && bindable(parent) {
                if base.is_empty() {
                    base = format!("({})", self.types.annotation(parent, &[]));
                }
                depth += 1;
            }
            if !base.is_empty() && !specials.needs_ancestors() && !sequence.needs_ancestors() {
                break;
            }
            current = inherited;
        }
        let members = self.instance_members(name, entries, unknown_base, sequence, specials);
        block(format!("class {name}{}{base}", generics(params)), members)
    }

    fn instance_members(
        &mut self,
        owner: &str,
        entries: Vec<(&Stmt, &[String])>,
        unknown_base: bool,
        sequence: Sequence<'_>,
        specials: SpecialMethods,
    ) -> Vec<String> {
        let names: Vec<_> = entries
            .iter()
            .filter_map(|(item, _)| match item {
                Stmt::Def { name, .. } | Stmt::Let { name, .. } => Some(name.clone()),
                Stmt::Impl {
                    callable: Some(_), ..
                } => Some("call".into()),
                _ => None,
            })
            .collect();
        self.types.enter_members(&names);
        let mut members = Vec::new();
        let mut seen = HashSet::new();
        let mut iterator = None;
        let mut iterable = None;
        for (item, scope) in entries {
            match item {
                Stmt::Impl {
                    callable: Some(call),
                    ..
                } => {
                    for method in ["call", "__call__"] {
                        if seen.insert(method) {
                            let signature = self.signature(
                                method,
                                &call.params,
                                &[],
                                &call.return_type,
                                true,
                                scope,
                            );
                            members.push(signature);
                        }
                    }
                }
                Stmt::Impl {
                    interface,
                    interface_args,
                    body,
                    ..
                } if matches!(interface.as_str(), "Iterator" | "Iterable") => {
                    let cursor = interface == "Iterator";
                    let arg = interface_args.first().cloned().or_else(|| {
                        let Stmt::Def { return_type, .. } = body.first()? else {
                            return None;
                        };
                        named_item(return_type, if cursor { "Option" } else { "Iterator" })
                    });
                    let ty = self
                        .types
                        .annotation(arg.as_deref().unwrap_or("any"), scope);
                    if cursor {
                        iterator = Some(ty);
                    } else {
                        iterable = Some(ty);
                    }
                }
                Stmt::Let {
                    name,
                    annotation,
                    value,
                    constant,
                    ..
                } if member(name) && seen.insert(name.as_str()) => {
                    let ty = if let Some(text) = annotation {
                        self.types.annotation(text, scope)
                    } else {
                        self.types.inferred(value, scope)
                    };
                    members.push(if *constant {
                        self.property(name, &ty)
                    } else {
                        format!("{name}: {ty}")
                    });
                }
                Stmt::Def {
                    name,
                    params,
                    type_params,
                    return_type,
                    ..
                } if (member(name) || protocol(name)) && seen.insert(name.as_str()) => {
                    if descriptor(name) {
                        if let Some(signature) =
                            self.descriptor_signature(owner, item, scope, false, &specials)
                        {
                            members.push(signature);
                        }
                        continue;
                    }
                    if name == "init" {
                        let init =
                            self.signature("__init__", params, type_params, "()", true, scope);
                        members.push(init);
                    } else if name == "__iter__" {
                        let element = named_item(return_type, "Iterator")
                            .or_else(|| named_item(return_type, "Array"));
                        iterable.get_or_insert_with(|| {
                            self.types
                                .annotation(element.as_deref().unwrap_or("any"), scope)
                        });
                        continue;
                    }
                    let signature =
                        self.signature(name, params, type_params, return_type, true, scope);
                    members.push(signature);
                }
                _ => {}
            }
        }
        if let Some((result, scope)) = sequence.item() {
            iterable = Some(self.types.annotation(result, scope));
        }
        self.types.leave_members();
        let typing = self.types.typing();
        specials.emit_hash(typing, &mut members);
        if unknown_base {
            // A decorated or imported parent is not a Python type that can
            // be inherited in this stub. Keep the known child members.
            if !seen.contains("init") {
                members.push(format!(
                    "def __init__(self, *args: {typing}.Any, **kwargs: {typing}.Any) -> None: ..."
                ));
            }
            members.push(format!(
                "def __getattr__(self, name: {}.str) -> {typing}.Any: ...",
                self.types.builtins()
            ));
        }
        if let Some(item) = iterator {
            members.push(format!("def __iter__(self) -> {typing}.Self: ..."));
            members.push(format!("def __next__(self) -> {item}: ..."));
        } else if let Some(item) = iterable {
            members.push(format!(
                "def __iter__(self) -> {typing}.Iterator[{item}]: ..."
            ));
        }
        members
    }

    fn enumeration(
        &mut self,
        name: &str,
        params: &[String],
        variants: &[EnumVariant],
        methods: &[Stmt],
        discriminator: Option<&str>,
    ) -> String {
        // Variant factories and unbound helpers live only on the enum
        // declaration. Keeping them on its metaclass also allows each
        // constructor to infer its own type parameters.
        let meta = self.types.private(&format!("_u_{name}_namespace"));
        let mut namespace = Vec::new();
        let mut exports = Vec::new();
        let typing = self.types.typing();
        let mut members = vec![format!(
            "def __new__(cls, _token: {typing}.Never, /) -> {typing}.Self: ..."
        )];
        if let Some(ty) = discriminator {
            let ty = self.types.annotation(ty, &[]);
            members.push(self.property("discriminator", &ty));
        }
        for variant in variants {
            let tag = &variant.name;
            if !public_name(tag) {
                continue;
            }
            // type.mro is a real inherited method of every metaclass.
            if tag == "mro" {
                namespace.push(format!("mro: {}.Any", self.types.typing()));
            }
            if variant.kind == EnumVariantKind::Unit {
                let ty = self.types.annotation(name, &[]);
                if member(tag) && tag != "mro" {
                    namespace.push(self.property(tag, &ty));
                }
                exports.push(format!("{tag}: {}.Final[{ty}]", self.types.typing()));
            } else {
                let signature = self.variant(name, params, variant);
                if member(tag) && tag != "mro" {
                    namespace.push(format!(
                        "@{}.staticmethod\n{signature}",
                        self.types.builtins()
                    ));
                }
                exports.push(signature);
            }
        }
        let names: Vec<_> = methods
            .iter()
            .filter_map(|item| match item {
                Stmt::Def { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        self.types.enter_members(&names);
        let mut sequence = Sequence::default();
        let mut specials = SpecialMethods::default();
        specials.layer(
            methods.iter().filter(
                |method| matches!(method, Stmt::Def{params,..} if enum_receiver(name,params)),
            ),
            0,
        );
        for method in methods {
            let Stmt::Def {
                name: label,
                params: args,
                type_params,
                return_type,
                ..
            } = method
            else {
                continue;
            };
            if !(member(label) || protocol(label)) {
                continue;
            }
            if enum_receiver(name, args) {
                sequence.observe(method, params, 1);
                if descriptor(label) {
                    if let Some(signature) =
                        self.descriptor_signature(name, method, params, true, &specials)
                    {
                        members.push(signature);
                    }
                    continue;
                }
                if matches!(
                    label.as_str(),
                    "__getitem__" | "__setitem__" | "__bool__" | "__len__"
                ) {
                    // A tag receives the same fixed host slots as a class.
                    members.push(self.signature(
                        label,
                        &args[1..],
                        type_params,
                        return_type,
                        true,
                        params,
                    ));
                    continue;
                }
                // Keep the declared first parameter. The method descriptor
                // binds it on a tag, but the declaration takes it explicitly.
                if label == "__iter__" {
                    let item = named_item(return_type, "Iterator")
                        .or_else(|| named_item(return_type, "Array"));
                    let result = format!("Iterator<{}>", item.as_deref().unwrap_or("any"));
                    members.push(self.signature(label, &[], type_params, &result, true, params));
                } else {
                    members.push(self.signature(
                        label,
                        args,
                        type_params,
                        return_type,
                        false,
                        params,
                    ));
                }
            } else if label == "mro" {
                namespace.push(format!("mro: {}.Any", self.types.typing()));
            } else if member(label) {
                let generics = [params, type_params].concat();
                let signature = self.signature(label, args, &generics, return_type, false, &[]);
                namespace.push(format!(
                    "@{}.staticmethod\n{signature}",
                    self.types.builtins()
                ));
            }
        }
        if let Some((result, scope)) = sequence.item() {
            let ty = self.types.annotation(result, scope);
            members.push(format!(
                "def __iter__(self) -> {}.Iterator[{ty}]: ...",
                self.types.typing()
            ));
        }
        self.types.leave_members();
        specials.emit_hash(self.types.typing(), &mut members);
        let declaration = block(
            format!("class {meta}({}.type)", self.types.builtins()),
            namespace,
        );
        let instance = block(
            format!("class {name}{}(metaclass={meta})", generics(params)),
            members,
        );
        format!("{declaration}\n{instance}\n{}\n", exports.join("\n"))
    }

    fn variant(&mut self, owner: &str, params: &[String], variant: &EnumVariant) -> String {
        let (kind, fields) = match &variant.kind {
            EnumVariantKind::Tuple(items) => (
                ParameterKind::PositionalOnly,
                items
                    .iter()
                    .enumerate()
                    .map(|(i, ty)| (format!("arg{i}"), ty.as_str()))
                    .collect::<Vec<_>>(),
            ),
            EnumVariantKind::Fields(items) => (
                ParameterKind::KeywordOnly,
                items
                    .iter()
                    .map(|(name, ty)| (name.clone(), ty.as_str()))
                    .collect(),
            ),
            EnumVariantKind::Unit => unreachable!("singleton variant"),
        };
        // Use the ordinary signature builder to erase result parameters
        // that cannot be inferred from this variant's payload.
        let result = if params.is_empty() {
            owner.to_owned()
        } else {
            format!("{owner}<{}>", params.join(","))
        };
        let args = fields.iter().map(|(label, ty)| {
            (
                label.as_str(),
                *ty,
                ParameterSpec {
                    kind,
                    optional: false,
                },
            )
        });
        self.callable(
            &variant.name,
            args,
            params,
            &result,
            CallKind::Function,
            &[],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn stub(source: &str) -> String {
        let path = Path::new("model.u");
        let program = u_syntax::parse("model.u", source).unwrap();
        let checked = u_types::analyze(&program, "model.u", source, &[], &HashMap::new());
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        let mut graph = Analysis::default();
        graph.expr_types.insert(path.to_owned(), checked.expr_types);
        Writer::new(&graph, path, &program).render()
    }

    #[test]
    fn constructors_private_bases_and_interface_and_callable_implementations() {
        let text = stub(
            r#"
pub interface Measure<T> {
    fn score(x: T, /, *, scale: int = ...) -> int
}
class Base {
    let count = 0
    const label: str = "base"
    fn init(start: int = 1) { self.count = start }
}
pub class Meter: Base { let unit = 1.0 }
impl Measure<int> for Meter {
    fn score(x: int, /, *, scale: int = 1) -> int: x * scale
}
impl fn(value: int, /, *, inc: int = 0) -> int for Meter { value + inc }
pub class Child: Meter {
    fn echo<V>(arg: V) -> V: arg
}
"#,
        );
        for expected in [
            "@_u_typing.runtime_checkable\nclass Measure[T](_u_typing.Protocol):",
            "def score(self, x: T, /, *, scale: _u_builtins.int = ...) -> _u_builtins.int",
            "class Meter:",
            "def __init__(self, start: _u_builtins.int = ...) -> None",
            "def init(self, start: _u_builtins.int = ...) -> None",
            "count: _u_builtins.int",
            "@_u_builtins.property\n    def label(self) -> _u_builtins.str",
            "unit: _u_builtins.float",
            "def score(self, x: _u_builtins.int, /, *, scale:",
            "def __call__(self, value: _u_builtins.int, /, *, inc:",
            "def call(self, value: _u_builtins.int, /, *, inc:",
            "class Child(Meter):\n    def echo[V](self, arg: V) -> V",
        ] {
            assert!(text.contains(expected), "missing {expected} in\n{text}");
        }
        assert!(!text.contains("class Base"));
    }

    #[test]
    fn generic_methods_and_iteration_slots_match_the_bridge() {
        let text = stub(
            r#"
pub class Box<T> {
    let data: [T] = []
    fn init(value: T) { self.data.append(value) }
    fn __len__() -> int: len(self.data)
    fn __getitem__(key: int) -> T: self.data[key]
    fn __setitem__(key: int, value: T) { self.data[key] = value }
}
pub class Cursor {}
impl Iterator<int> for Cursor { fn next() -> Option<int>: None }
pub class Sequence {}
impl Iterable<int> for Sequence { fn iter() -> Iterator<int>: range(3) }
"#,
        );
        assert!(text.contains("class Box[T]:"));
        assert!(text.contains("def __init__(self, value: T) -> None"));
        assert!(text.contains("def _ulang_getitem(self, key: _u_typing.SupportsIndex) -> T"));
        assert!(text.contains(
            "def _ulang_setitem(self, key: _u_typing.SupportsIndex, replacement: T) -> None"
        ));
        assert!(text.contains("__getitem__ = _ulang_getitem"));
        assert!(text.contains("__setitem__ = _ulang_setitem"));
        assert!(text.contains("def __iter__(self) -> _u_typing.Iterator[T]"));
        assert!(text.contains("def __iter__(self) -> _u_typing.Self"));
        assert!(text.contains("def __next__(self) -> _u_builtins.int"));
        assert!(text.contains("def __iter__(self) -> _u_typing.Iterator[_u_builtins.int]"));
    }

    #[test]
    fn payload_factories_are_scoped_to_the_module_and_the_enum_declaration() {
        let text = stub(
            r#"
pub enum Outcome<T, E> {
    Empty
    Good(T)
    Fault { message: str, code: E }
    fn label(state: Outcome<T, E>) -> str: "ok"
    fn kind(*, state: Outcome<T, E>) -> str: "kind"
    fn version() -> int: 1
}
pub enum Status: int {
    1: Idle
    2: Busy(int)
}
"#,
        );
        let (namespace, rest) = text.split_once("class Outcome[T, E](metaclass=").unwrap();
        let (instance, module) = rest.split_once("Empty: _u_typing.Final").unwrap();
        for signature in [
            "def Good[T](arg0: T, /) -> Outcome[T, _u_typing.Any]",
            "def Fault[E](*, message: _u_builtins.str, code: E) -> Outcome[_u_typing.Any, E]",
        ] {
            assert!(namespace.contains(signature), "{text}");
            assert!(module.contains(signature), "{text}");
            assert!(!instance.contains(signature));
        }
        assert!(namespace.contains("def version() -> _u_builtins.int"));
        assert!(namespace.contains("def kind[T, E](*, state: Outcome[T, E])"));
        assert!(!instance.contains("version"));
        assert!(instance.contains("def __new__(cls, _token: _u_typing.Never, /)"));
        assert!(instance.contains("def label(state: Outcome[T, E]) -> _u_builtins.str"));
        assert!(module.contains("def discriminator(self) -> _u_builtins.int"));
        assert!(module.contains("Idle: _u_typing.Final[Status]"));
    }

    #[test]
    fn inherited_and_enum_protocols_follow_the_complete_set_of_methods() {
        let text = stub(
            r#"
pub class __Hidden { let count = 4 }
pub class Row: __Hidden { fn __getitem__(i: int) -> bool: i < self.count }
pub class Rows: Row { fn __len__() -> int: self.count }
pub enum Axis {
    Horizontal
    fn __len__(axis: Axis) -> int: 2
    fn __getitem__(axis: Axis, i: int) -> str: "x"
}
"#,
        );
        assert!(!text.contains("class Row(_u_typing.Any)"));
        assert!(text.contains("class Rows(Row):"));
        assert_eq!(text.matches("def __iter__(self)").count(), 2);
        assert!(text.contains("def __iter__(self) -> _u_typing.Iterator[_u_builtins.bool]"));
        assert!(text.contains("def __iter__(self) -> _u_typing.Iterator[_u_builtins.str]"));
    }

    #[test]
    fn mappings_do_not_advertise_an_implicit_sequence_iterator() {
        let text = stub(
            r#"
pub class Mapping {
    fn __len__() -> int: 1
    fn __getitem__(key: str) -> str: key
}
pub class Keys: Mapping { fn __iter__() -> [str]: ["a"] }
pub class Dynamic {
    fn __len__() -> int: 1
    fn __getitem__(key: any, factor: int = 2) -> any: key
}
pub class Multi {
    fn __len__() -> int: 1
    fn __getitem__(i: int, j: int) -> int: i + j
}
pub enum Named {
    Default
    fn __len__(row: Named) -> int: 1
    fn __getitem__(row: Named, key: str) -> str: key
}
"#,
        );
        assert_eq!(text.matches("def __iter__(self)").count(), 2, "{text}");
        assert!(text.contains("def __iter__(self) -> _u_typing.Iterator[_u_builtins.str]"));
        assert!(text.contains("def __iter__(self) -> _u_typing.Iterator[_u_typing.Any]"));
    }

    #[test]
    fn every_registered_descriptor_requires_a_declared_receiver() {
        let names = include_str!("../../../../stdlib/python/slots.txt")
            .split_ascii_whitespace()
            .collect::<Vec<_>>();
        assert!(!names.is_empty());
        assert_eq!(names.len(), names.iter().collect::<HashSet<_>>().len());
        let mut classes = String::from("pub class Methods {\n");
        let mut tags = String::from("pub enum Signals { Signal\n");
        let mut fields = String::from("pub class Fields {\n");
        let mut helpers = String::from("pub enum Helpers { Only\n");
        for name in &names {
            assert!(descriptor(name));
            classes.push_str(&format!("fn {name}(value:int)->int:value\n"));
            tags.push_str(&format!("fn {name}(tag:Signals, value:int)->int:value\n"));
            fields.push_str(&format!("let {name}=|value:int|value\n"));
            helpers.push_str(&format!("fn {name}(value:int)->int:value\n"));
        }
        let text = stub(&format!("{classes}}}\n{tags}}}\n{fields}}}\n{helpers}}}\n"));
        let methods = text
            .split_once("class Methods:")
            .unwrap()
            .1
            .split_once("class _u_Signals_namespace")
            .unwrap()
            .0;
        let tags = text
            .split_once("class Signals(")
            .unwrap()
            .1
            .split_once("Signal: _u_typing.Final")
            .unwrap()
            .0;
        for name in names {
            for section in [methods, tags] {
                assert!(
                    section.contains(&format!("    {name} = ")),
                    "missing {name}"
                );
            }
        }
        assert!(text.contains("class Fields: ..."));
        let helpers = text.split_once("class Helpers(").unwrap().1;
        assert!(helpers.contains("def __new__("));
        assert!(!helpers.contains(" = _u_Helpers_"));
    }

    #[test]
    fn descriptor_names_are_private_and_deletion_only_widens_a_positional_integer_key() {
        let text = stub(
            r#"
pub let _u_Pos_delitem = 2
class Deletion { fn __delitem__(at:int, /, *, offset:int=0)->int:at+offset }
pub class Pos: Deletion {}
pub class Table<T> {
    fn __delitem__(key:str, default:T)->T: default
    fn __matmul__<U>(payload:U)->U:payload
}
pub class Batch { fn __delitem__(*keys:int)->int:len(keys) }
pub class Named { fn __delitem__(*, key:int)->int:key }
pub class Options { fn __delitem__(**keys:int)->int:len(keys) }
pub interface Remove { fn __delitem__(index:int)->int }
pub enum Tag {
    Present
    fn __delitem__(entry:Tag, x:int=1)->int:x
    fn __sub__(*, entry:Tag)->int:0
}
"#,
        );
        for signature in [
            "def _u_Pos_delitem_2(self: Pos, at: _u_typing.SupportsIndex, /, *, offset: _u_builtins.int = ...) -> _u_builtins.int",
            "def _u_Table_delitem[T](self: Table[T], key: _u_builtins.str, default: T) -> T",
            "def _u_Table_matmul[T, U](self: Table[T], payload: U) -> U",
            "def _u_Batch_delitem(self: Batch, *keys: _u_typing.SupportsIndex) -> _u_builtins.int",
            "def _u_Named_delitem(self: Named, *, key: _u_builtins.int)",
            "def _u_Options_delitem(self: Options, **keys: _u_builtins.int)",
            "def invoke(self: _u_typing.Any, index: _u_typing.SupportsIndex) -> _u_builtins.int",
            "def _u_Tag_delitem(entry: Tag, x: _u_typing.SupportsIndex = ...) -> _u_builtins.int",
        ] {
            assert!(text.contains(signature), "missing {signature}: {text}");
        }
        assert!(!text.contains("__sub__"));
        assert!(!text.contains("_ulang_delitem"));
        assert!(text.contains("class Pos:\n    __delitem__ = _u_Pos_delitem_2"));
    }

    #[test]
    fn hashability_is_decided_per_declaration_including_flattened_bases_and_tags() {
        let text = stub(
            r#"
class Base { fn __hash__()->int:17 }
class NoHash:Base { fn __eq__(other:any)->bool:true }
pub class Disabled:NoHash {}
pub class Restored:Disabled { fn __hash__()->int:19 }
pub class Unchanged:Disabled { fn __eq__(other:any)->bool:true }
pub class Explicit {
    fn __eq__(other:any)->bool:false
    fn __hash__()->int:1
}
pub enum Tag {
    Present
    fn __eq__(entry:Tag, other:any)->bool:false
    fn __hash__(key:int)->int:key
}
"#,
        );
        assert_eq!(
            text.matches("__hash__: _u_typing.ClassVar[None]").count(),
            2,
            "{text}"
        );
        assert_eq!(text.matches("def __hash__(self)").count(), 2, "{text}");
        assert!(text.contains("class Restored(Disabled):\n    def __hash__"));
        assert!(!text.contains("def __hash__(key:"));
    }

    #[test]
    fn descriptor_helpers_bind_generics_outside_the_class_and_restore_member_scope() {
        let text = stub(
            r#"
pub class Box<T> {
    let Box = 1
    let T = 2
    fn __add__(rhs:T) -> T: rhs
    fn ordinary(rhs:T) -> T: rhs
}
"#,
        );
        assert!(
            text.contains("def _u_Box_add[T](self: Box[T], rhs: T) -> T"),
            "{text}"
        );
        assert!(
            text.contains("def ordinary(self, rhs: _u_typing.Any) -> _u_typing.Any"),
            "{text}"
        );
    }

    #[test]
    fn interface_slots_preserve_labels_and_specialize_their_receiver() {
        let text = stub(
            r#"
pub interface Ops<T> {
    fn __mul__(factor:T)->T
    fn __add__(self:T, _u_receiver:T)->T
    fn __eq__(other:int)->bool
    fn __delitem__(key:int)->int
    fn __neg__()->T
}
"#,
        );
        for signature in [
            "class _u_Ops_mul[T]:",
            "def invoke(self: _u_typing.Any, factor: T) -> T",
            "def invoke(_u_receiver_2: _u_typing.Any, self: T, _u_receiver: T) -> T",
            "__mul__ = _u_Ops_mul[T].invoke",
            "__eq__ = _u_Ops_eq[T].invoke",
            "def invoke(self: _u_typing.Any, key: _u_typing.SupportsIndex)",
            "def __neg__(self) -> T",
        ] {
            assert!(text.contains(signature), "missing {signature}: {text}");
        }
    }

    #[test]
    fn fixed_subscript_slots_do_not_expose_an_unbindable_declaration() {
        let text = stub(
            r#"
pub class Wrong {
    fn __getitem__(*, index:int)->int:index
    fn __setitem__(index:int)->str:"wrong"
}
"#,
        );
        assert!(text.contains("def _ulang_getitem(self, key: _u_typing.Never) -> _u_typing.Never"));
        assert!(text.contains(
            "def _ulang_setitem(self, key: _u_typing.Never, replacement: _u_typing.Never) -> None"
        ));
    }

    #[test]
    fn reserved_and_shadowed_names_never_emit_invalid_definitions() {
        let text = stub(
            r#"
pub let _u_Status_namespace = 4
pub class Attributes<from, T> {
    let property = 3
    const label = "private"
    fn from() -> int: 8
    fn read(x: T, y: from) -> T: x
    fn reserved(*, lambda: str) -> str: lambda
    fn __reduce_ex__() -> str: "hidden"
}
pub enum Status {
    Ready
    from(int)
    Blocked { lambda: str }
}
pub class Label {}
pub class Wrapper {
    let Label: Label = Label()
    fn label(value: Label) -> Label: value
}
pub enum Token { Data { __x: int, _u_Token_namespace__x: int } }
"#,
        );
        assert!(text.contains("class Attributes[T]:"));
        assert!(text.contains("def read(self, x: T, y: _u_typing.Any) -> T"));
        assert!(text.contains("def label(self, value: _u_typing.Any) -> _u_typing.Any"));
        assert!(!text.contains("class _u_Status_namespace("));
        assert!(!text.contains("def from("));
        assert!(!text.contains("def __reduce_ex__("));
        assert!(!text.contains("__x:"));
        assert!(text.contains("def Data(*args: _u_typing.Any, **kwargs: _u_typing.Any) -> Token"));
    }
}
