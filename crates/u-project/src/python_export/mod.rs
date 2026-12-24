//! Produce a Python stub for the public view of a checked U module.
//! This pass has no interpreter or native loader. It reads declarations and
//! checker results from one analysis snapshot, never initializers or defaults.
use crate::Analysis;
use std::{collections::HashSet, path::Path};
use u_syntax::{InterfaceMethod, Param, ParameterKind, ParameterSpec, Program, Stmt};

mod classes;
mod slots;
mod types;

/// U identifiers are ASCII. Soft keywords (including `type` and `match`)
/// remain available in declaration and parameter positions.
pub fn ident(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(
            name,
            "False"
                | "None"
                | "True"
                | "__debug__"
                | "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "try"
                | "while"
                | "with"
                | "yield"
        )
}

fn public_name(name: &str) -> bool {
    ident(name) && !(name.starts_with("__") && name.ends_with("__"))
}

/// Python rewrites private identifiers inside a class, even in a method's
/// parameter list. For example, __x can collide with _Layer__x. Python
/// typing tools can also treat such a parameter as positional-only.
fn bindable(name: &str) -> bool {
    ident(name) && (!name.starts_with("__") || name.ends_with("__"))
}

fn generics(names: &[String]) -> String {
    let names: Vec<_> = names
        .iter()
        .filter(|n| bindable(n))
        .map(String::as_str)
        .collect();
    if names.is_empty() {
        String::new()
    } else {
        format!("[{}]", names.join(", "))
    }
}

#[derive(Clone, Copy)]
enum CallKind<'a> {
    Function,
    Method,
    // A module-private descriptor signature includes an explicit receiver.
    Descriptor(&'a str),
}

type Parameter<'a> = (&'a str, &'a str, ParameterSpec);

/// The host slot consumes exactly the key and, for writes, a replacement.
/// These are Python labels, independent of U defaults, names and variadics.
fn item_labels(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "_ulang_getitem" | "__getitem__" => Some(&["key"]),
        "_ulang_setitem" | "__setitem__" => Some(&["key", "replacement"]),
        _ => None,
    }
}

fn item_parameters<'a>(labels: &[&'a str], params: &[Parameter<'a>]) -> Option<Vec<Parameter<'a>>> {
    let mut pos = 0;
    let mut slots = Vec::with_capacity(labels.len());
    for label in labels {
        let (_, ty, spec) = *params.get(pos)?;
        match spec.kind {
            ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed => pos += 1,
            ParameterKind::VarPositional => {}
            _ => return None,
        }
        slots.push((*label, ty, ParameterSpec::default()));
    }
    params[pos..]
        .iter()
        .all(|(_, _, spec)| {
            spec.optional
                || matches!(
                    spec.kind,
                    ParameterKind::VarPositional | ParameterKind::VarKeyword
                )
        })
        .then_some(slots)
}

/// Render a shared parameter list for declarations and inferred callbacks.
/// Labels, defaults, star separators and generic inference must agree across
/// both, even if the Python value was read from a container.
fn arguments<'a, 'b>(
    params: impl Iterator<Item = (&'b str, String, ParameterSpec)>,
    receiver: Option<&str>,
    type_params: &'a [String],
) -> (String, String, Vec<&'a str>) {
    let mut fields = Vec::new();
    if let Some(receiver) = receiver {
        fields.push(receiver.to_owned());
    }
    let mut positional_only = false;
    let mut star = false;
    let mut input_names = HashSet::new();
    for (label, ty, spec) in params {
        if positional_only && spec.kind != ParameterKind::PositionalOnly {
            fields.push("/".to_owned());
            positional_only = false;
        }
        let marker = match spec.kind {
            ParameterKind::PositionalOnly => {
                positional_only = true;
                ""
            }
            ParameterKind::PositionalOrNamed => "",
            ParameterKind::VarPositional => {
                star = true;
                "*"
            }
            ParameterKind::KeywordOnly => {
                if !star {
                    fields.push("*".into());
                    star = true;
                }
                ""
            }
            ParameterKind::VarKeyword => "**",
        };
        let default = if spec.optional { " = ..." } else { "" };
        // A Python type variable must be inferable from some input.
        // Look at exported type atoms, since an opaque parameter may
        // have lost a U type variable. A qualified host path is one atom.
        if !type_params.is_empty() {
            input_names.extend(
                ty.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.')))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        }
        fields.push(format!("{marker}{label}: {ty}{default}"));
    }
    if positional_only {
        fields.push("/".into());
    }
    let args = fields.join(", ");
    let mut used = Vec::new();
    let mut erased = Vec::new();
    for param in type_params {
        if input_names.contains(param) {
            used.push(param.clone());
        } else {
            erased.push(param.as_str());
        }
    }
    (args, generics(&used), erased)
}

struct Writer<'a> {
    program: &'a Program,
    types: types::Types<'a>,
    // Descriptor aliases preserve keyword labels for Python type checkers
    // which otherwise assume all dunder parameters are positional-only.
    descriptors: Vec<String>,
}

impl<'a> Writer<'a> {
    fn new(graph: &'a Analysis, path: &'a Path, program: &'a Program) -> Self {
        Self {
            program,
            types: types::Types::new(graph, path, program),
            descriptors: Vec::new(),
        }
    }

    fn signature(
        &mut self,
        name: &str,
        params: &[Param],
        type_params: &[String],
        result: &str,
        receiver: bool,
        scope: &[String],
    ) -> String {
        let parameters = params
            .iter()
            .map(|p| (p.name.as_str(), p.annotation_or_any(), p.spec()));
        // Mirror the bridge's real aliases. Checkers can otherwise mark
        // double-underscore methods positional-only even for explicit calls.
        let slot = match (receiver, name) {
            (true, "__getitem__") => "_ulang_getitem",
            (true, "__setitem__") => "_ulang_setitem",
            _ => {
                let kind = if receiver {
                    CallKind::Method
                } else {
                    CallKind::Function
                };
                return self.callable(name, parameters, type_params, result, kind, scope);
            }
        };
        let method = self.callable(
            slot,
            parameters,
            type_params,
            result,
            CallKind::Method,
            scope,
        );
        format!("{method}\n{name} = {slot}")
    }

    fn interface_signature(
        &mut self,
        owner: &str,
        method: &InterfaceMethod,
        scope: &[String],
    ) -> String {
        let parameters = method.params.iter().enumerate().map(|(i, (name, ty))| {
            (
                name.as_str(),
                ty.as_str(),
                method.param_specs.get(i).copied().unwrap_or_default(),
            )
        });
        if slots::descriptor(&method.name)
            && slots::needs_alias(
                &method.name,
                parameters.clone().map(|(_, _, spec)| spec.kind),
            )
        {
            return self.interface_descriptor(
                owner,
                method,
                scope,
                &parameters.collect::<Vec<_>>(),
            );
        }
        self.callable(
            &method.name,
            parameters,
            &method.type_params,
            &method.return_type,
            CallKind::Method,
            scope,
        )
    }

    fn callable<'b>(
        &mut self,
        name: &str,
        params: impl Iterator<Item = Parameter<'b>>,
        type_params: &[String],
        result: &str,
        kind: CallKind<'_>,
        enclosing: &[String],
    ) -> String {
        let receiver = matches!(kind, CallKind::Method);
        // The native truth and size slots consume no arguments, even
        // when the U declaration supplies optional parameters.
        if receiver && matches!(name, "__bool__" | "__len__") {
            let ty = if name == "__bool__" { "bool" } else { "int" };
            return format!("def {name}(self) -> {}.{ty}: ...", self.types.builtins());
        }
        let scope = [enclosing, type_params].concat();
        let params = params.collect::<Vec<_>>();
        let slot = receiver.then(|| item_labels(name)).flatten();
        let subscript = slot.is_some();
        let (params, result) = if let Some(labels) = slot {
            let read = matches!(name, "_ulang_getitem" | "__getitem__");
            let Some(bound) = item_parameters(labels, &params) else {
                // The Python slot still has its fixed labels, but no call
                // can bind a declaration requiring a different arity.
                let typing = self.types.typing();
                let args = labels
                    .iter()
                    .map(|label| format!("{label}: {typing}.Never"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let result = if read {
                    format!("{typing}.Never")
                } else {
                    "None".into()
                };
                return format!("def {name}(self, {args}) -> {result}: ...");
            };
            (bound, if read { result } else { "()" })
        } else {
            (params, result)
        };
        // Inspect all labels before rendering any parameter type. A fallback
        // must not import dependencies referenced only by erased inputs.
        if params
            .iter()
            .any(|(label, _, _)| !bindable(label) || (receiver && *label == "self"))
        {
            // A Python keyword can still be supplied through **kwargs at
            // runtime. A replacement label would describe an invalid call.
            let prefix = if receiver { "self, " } else { "" };
            let erased = type_params.iter().map(String::as_str).collect::<Vec<_>>();
            let output = self.types.result(result, &scope, &erased);
            let typing = self.types.typing();
            return format!(
                "def {name}({prefix}*args: {typing}.Any, **kwargs: {typing}.Any) -> {output}: ..."
            );
        }
        let params = params
            .into_iter()
            .enumerate()
            .map(|(position, (label, annotation, spec))| {
                let deletion_key = match kind {
                    CallKind::Descriptor("__delitem__") => position == 1,
                    CallKind::Method if name == "__delitem__" => position == 0,
                    _ => false,
                } && !matches!(
                    spec.kind,
                    ParameterKind::KeywordOnly | ParameterKind::VarKeyword
                );
                let ty = if ((subscript && position == 0) || deletion_key) && annotation == "int" {
                    format!("{}.SupportsIndex", self.types.typing())
                } else {
                    self.types.annotation(annotation, &scope)
                };
                (label, ty, spec)
            });
        let (args, generic, erased) = arguments(params, receiver.then_some("self"), type_params);
        let result = self.types.result(result, &scope, &erased);
        format!("def {name}{generic}({args}) -> {result}: ...")
    }

    fn render(&mut self) -> String {
        let mut declarations = Vec::new();
        let mut names = Vec::new();
        let mut functions = HashSet::new();
        let dynamic = format!("{}.Any", self.types.typing());
        for item in &self.program.items {
            let (name, decorators) = match item {
                Stmt::Def {
                    public: true,
                    name,
                    decorators,
                    ..
                }
                | Stmt::Class {
                    public: true,
                    name,
                    decorators,
                    ..
                }
                | Stmt::Interface {
                    public: true,
                    name,
                    decorators,
                    ..
                }
                | Stmt::Enum {
                    public: true,
                    name,
                    decorators,
                    ..
                }
                | Stmt::Let {
                    public: true,
                    name,
                    decorators,
                    ..
                } => (name, decorators),
                Stmt::Mod {
                    public: true,
                    paths,
                    ..
                } => {
                    for name in paths.iter().filter_map(|path| path.last()) {
                        names.push(name);
                        if public_name(name) {
                            declarations.push(format!("{name}: {dynamic}"));
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            names.push(name);
            let valid = public_name(name);
            if let Stmt::Enum { variants, .. } = item {
                for variant in variants {
                    names.push(&variant.name);
                    if (!valid || !decorators.is_empty()) && public_name(&variant.name) {
                        declarations.push(format!("{}: {dynamic}", variant.name));
                    }
                }
            }
            if !valid {
                continue;
            }
            // A decorator can return an unrelated value.
            if !decorators.is_empty() {
                declarations.push(format!("{name}: {dynamic}"));
                continue;
            }
            let text = match item {
                Stmt::Def {
                    params,
                    return_type,
                    type_params,
                    ..
                } => {
                    functions.insert(name);
                    self.signature(name, params, type_params, return_type, false, &[])
                }
                Stmt::Class { .. } | Stmt::Interface { .. } | Stmt::Enum { .. } => {
                    self.nominal(item)
                }
                Stmt::Let {
                    annotation,
                    value,
                    constant,
                    ..
                } => {
                    // An unannotated alias of a visible function retains
                    // all binding modes and defaults of the original.
                    if annotation.is_none()
                        && let u_syntax::ExprKind::Name(original) = &value.kind
                        && functions.contains(original)
                    {
                        functions.insert(name);
                        declarations.push(format!("{name} = {original}"));
                        continue;
                    }
                    let value_type = if let Some(ty) = annotation {
                        self.types.annotation(ty, &[])
                    } else {
                        self.types.inferred(value, &[])
                    };
                    if *constant {
                        format!("{name}: {}.Final[{value_type}]", self.types.typing())
                    } else {
                        format!("{name}: {value_type}")
                    }
                }
                _ => unreachable!("public declaration"),
            };
            declarations.push(text.trim_end().to_owned());
        }
        let mut result = String::from("# Generated by ulang export-pyi for a scoped U import.\n");
        result.push_str(&self.types.imports());
        result.push_str(&format!("\n__ulang__: {}.Module\n", self.types.runtime()));
        let mut visible = Vec::new();
        for name in names {
            if public_name(name) {
                visible.push(format!("\"{name}\""));
            } else {
                result.push_str(&format!(
                    "# Reserved in Python. Access with __ulang__[\"{name}\"].\n"
                ));
            }
        }
        result.push_str(&format!("__all__ = [{}]\n", visible.join(", ")));
        for declaration in self
            .types
            .iterable_protocol()
            .into_iter()
            .chain(self.types.callback_protocols())
            .chain(std::mem::take(&mut self.descriptors))
            .chain(declarations)
        {
            result.push('\n');
            result.push_str(&declaration);
            result.push('\n');
        }
        result
    }
}

/// Render a checked module using the same source snapshot as the Python
/// extension. Do not let a failed dependency publish a partial interface.
pub fn render(graph: &Analysis, path: &Path) -> Option<String> {
    if !graph.problems.is_empty() {
        return None;
    }
    let program = graph.programs.get(path)?;
    Some(Writer::new(graph, path, program).render())
}
