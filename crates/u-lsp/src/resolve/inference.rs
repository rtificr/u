//! Expression inference for navigation and completion. A query follows only
//! indexed spans and the selected environment's already loaded metadata. No
//! imports, attribute access or library calls are made here.
use super::{Id, Intrinsic, Kind, Server, TokenKind};
use crate::index::{Argument, LambdaInput, Operation, Parameter, Projection, Source, Step};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    rc::Rc,
};
use u_syntax::{BinaryOp, ComparisonOp, ParameterKind, Span, Spread, UnaryOp};
use u_types::Type;

mod adapter;
mod dispatch;
mod records;
mod sequences;
mod storage;
mod streams;
use adapter::Adapter;
pub(crate) use records::RecordView;
pub(crate) use storage::AliasShape;
use storage::Stored;

type Ty = Rc<Value>;
type Bindings = HashMap<String, Ty>;
type Arguments = Vec<(Option<String>, Option<Ty>)>;
type Frame = HashMap<Id, Ty>;
const LABEL_BUDGET: usize = 64;

#[derive(Clone, Debug)]
struct Closure {
    uri: String,
    parameters: Vec<usize>,
    body: Span,
    captures: Frame,
}

/// Python reserves `...` in two places. Neither spelling implies a
/// one-slot tuple or a zero-argument callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arity {
    Fixed,
    /// An incomplete view of a longer tuple can supply a known prefix,
    /// never a suffix, exact spread arity or a common item for iteration.
    TuplePrefix,
    RepeatedTuple,
    OpenCallback,
}

/// Retain the defining document of each type argument. A value returned by
/// 'wrapper.collect(other.make())' need not be visible by name in 'wrapper'.
#[derive(Clone, Debug)]
struct Value {
    name: String,
    symbol: Option<Id>,
    args: Vec<Ty>,
    // An iterator union can expose a common read projection while keeping
    // its original checked type visible on hover.
    union_label: Option<Rc<str>>,
    arity: Arity,
    // Member lookup can see through references. Sequence operators require
    // an actual integer and sequence, without an implicit dereference.
    references: u8,
    callable: Option<Id>,
    receiver: Option<Ty>,
    // A dot call to a free function supplies an ordinary argument.
    chained: Option<Ty>,
    /// Shape of a typed tuple subclass returned from an uninspected module.
    /// Keep its nominal name and generic arguments for ordinary member access.
    tuple_hint: Option<Ty>,
    adapter: Option<Rc<Adapter>>,
    stored: Option<Rc<Stored>>,
    closure: Option<Closure>,
    literal: Option<String>,
}

impl Value {
    fn new(name: &str, symbol: Option<Id>, args: Vec<Ty>) -> Ty {
        Rc::new(Self {
            name: name.to_owned(),
            symbol,
            args,
            union_label: None,
            arity: Arity::Fixed,
            references: 0,
            callable: None,
            receiver: None,
            chained: None,
            tuple_hint: None,
            adapter: None,
            stored: None,
            closure: None,
            literal: None,
        })
    }

    fn tuple(items: Vec<Ty>, truncated: bool) -> Ty {
        let mut tuple = Self::new("tuple", None, items);
        if truncated {
            Rc::make_mut(&mut tuple).arity = Arity::TuplePrefix;
        }
        tuple
    }

    fn repeated_tuple(item: Ty) -> Ty {
        let mut ty = Self::new("tuple", None, vec![item]);
        Rc::make_mut(&mut ty).arity = Arity::RepeatedTuple;
        ty
    }

    fn fixed_tuple(&self) -> bool {
        self.name == "tuple" && self.arity == Arity::Fixed
    }

    fn callback_inputs(&self) -> Option<&[Ty]> {
        if self.name != "fn" || self.arity == Arity::OpenCallback {
            return None;
        }
        self.args.split_last().map(|(_, inputs)| inputs)
    }

    fn common_item(&self) -> Option<&Ty> {
        if self.arity == Arity::TuplePrefix {
            return None;
        }
        let first = self.args.first()?;
        self.args[1..]
            .iter()
            .all(|other| Self::same_type(first, other))
            .then_some(first)
    }

    fn is_class(&self) -> bool {
        self.symbol.is_some() && self.callable == self.symbol
    }

    /// Rendered labels lose both provenance and truncated generic arguments.
    /// Only join expressions whose full type identities agree. Bound the walk
    /// since a substitution can share the same child many times in a DAG.
    fn same_type(a: &Ty, b: &Ty) -> bool {
        fn equal(a: &Ty, b: &Ty, fuel: &mut usize) -> bool {
            if Rc::ptr_eq(a, b) {
                return true;
            }
            if *fuel == 0
                || a.symbol != b.symbol
                || a.name != b.name
                || a.union_label != b.union_label
                || a.arity != b.arity
                || a.references != b.references
                || a.callable != b.callable
                || a.stored.as_ref().map(|s| &s.label) != b.stored.as_ref().map(|s| &s.label)
                || a.args.len() != b.args.len()
                || a.closure.is_some()
                || b.closure.is_some()
                || a.adapter.is_some()
                || b.adapter.is_some()
            {
                return false;
            }
            *fuel -= 1;
            let same = |x: &Option<Ty>, y: &Option<Ty>, fuel: &mut usize| match (x, y) {
                (Some(a), Some(b)) => equal(a, b, fuel),
                (None, None) => true,
                _ => false,
            };
            same(&a.receiver, &b.receiver, fuel)
                && same(&a.chained, &b.chained, fuel)
                && same(&a.tuple_hint, &b.tuple_hint, fuel)
                && a.args.iter().zip(&b.args).all(|(a, b)| equal(a, b, fuel))
        }
        equal(a, b, &mut 96)
    }

    fn label(&self) -> String {
        let mut budget = LABEL_BUDGET;
        self.label_with_budget(&mut budget)
    }

    fn label_with_budget(&self, budget: &mut usize) -> String {
        // Repeated nested generic substitutions form DAGs. Bound expansion
        // even for adversarially recursive source and foreign annotations.
        fn render_base(v: &Value, budget: &mut usize) -> String {
            if *budget == 0 {
                return "…".into();
            }
            *budget -= 1;
            if let Some(form) = &v.stored {
                return form.label.clone();
            }
            if let Some(label) = &v.union_label {
                return label.to_string();
            }
            if v.args.is_empty() {
                return v.name.clone();
            }
            let mut out = Vec::new();
            for a in &v.args {
                if *budget == 0 {
                    out.push("…".to_string());
                    break;
                }
                out.push(a.label_with_budget(budget));
            }
            let args = out.join(", ");
            match v.name.as_str() {
                "tuple" if v.arity == Arity::RepeatedTuple => format!("tuple[{args}, ...]"),
                "fn" if v.arity == Arity::OpenCallback => format!("Callable[..., {args}]"),
                "tuple" if out.len() == 1 => format!("({args},)"),
                "tuple" => format!("({args})"),
                "fn" if !out.is_empty() => format!(
                    "fn({}) -> {}",
                    out[..out.len() - 1].join(", "),
                    out.last().unwrap()
                ),
                "Array" => format!("[{args}]"),
                "Dict" => format!("dict<{args}>"),
                _ => format!("{}<{args}>", v.name),
            }
        }
        // A reference is a type layer even when its pointee is a scalar or
        // a stored callable. Separate repeated '&' tokens from logical &&.
        let refs = usize::from(self.references).min(*budget);
        *budget -= refs;
        let base = render_base(self, budget);
        if refs == 0 {
            base
        } else {
            format!("{}&{base}", "& ".repeat(refs - 1))
        }
    }
}

/// Split outer arguments only, preserving nested U and Python generics.
fn split_top(text: &str, delimiter: char) -> Vec<&str> {
    let mut level = 0usize;
    let mut quote = None;
    let mut escaped = false;
    let mut previous = None;
    text.split(|ch| {
        if let Some(end) = quote {
            if !escaped && ch == end {
                quote = None
            }
            escaped = !escaped && ch == '\\';
            return false;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '[' | '(' | '<' => level += 1,
            '>' if previous == Some('-') => (),
            ']' | ')' | '>' => level = level.saturating_sub(1),
            _ => {}
        }
        previous = Some(ch);
        ch == delimiter && level == 0
    })
    .map(str::trim)
    .filter(|p| !p.is_empty())
    .take(64)
    .collect()
}

/// A callback can itself take a callback. The first arrow can belong
/// to an inner parameter rather than the function whose type is requested.
fn function_parts(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim().strip_prefix("fn(")?;
    let mut depth = 0usize;
    for (at, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            ')' => {
                let result = rest[at + 1..].trim_start().strip_prefix("->")?.trim();
                return Some((&rest[..at], result));
            }
            _ => (),
        }
    }
    None
}

fn parts(text: &str) -> (&str, Vec<&str>) {
    let text = text
        .trim()
        .trim_matches(['\'', '"'])
        .trim_start_matches(['&', '~'])
        .trim_start_matches("type ");
    let Some(open) = text.find(['[', '<', '(']) else {
        return (text, Vec::new());
    };
    if !text.ends_with([']', '>', ')']) {
        return (text, Vec::new());
    }
    let head = match &text[..open] {
        "" if text.starts_with('[') => "Array",
        "" => "tuple",
        name => name,
    };
    (head.trim(), split_top(&text[open + 1..text.len() - 1], ','))
}

fn primitive_name(name: &str) -> &str {
    match name {
        "list" | "List" | "Sequence" | "MutableSequence" => "Array",
        "dict" | "Mapping" | "MutableMapping" => "Dict",
        "Tuple" => "tuple",
        "integer" => "int",
        "EllipsisType" => "ellipsis",
        name => name,
    }
}

fn python_type_namespace(module: &str) -> bool {
    matches!(
        module,
        "builtins" | "typing" | "typing_extensions" | "collections.abc"
    )
}

fn python_type_name(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((module, name)) if python_type_namespace(module) => name,
        _ => path,
    }
}

fn non_null<'a>(alternatives: &[&'a str]) -> Option<&'a str> {
    let mut candidates = alternatives
        .iter()
        .copied()
        .filter(|t| !matches!(*t, "None" | "NoneType" | "()"));
    let single = candidates.next()?;
    candidates.next().is_none().then_some(single)
}

/// Preserve the raw output pattern so a higher-order generic can bind
/// its result variable after its ordinary arguments establish the inputs.
/// None for the parameter list means Callable[..., R], unlike a fixed [].
fn callback_parts(mut text: &str, python: bool) -> Option<(Option<&str>, &str)> {
    if !python {
        let (inputs, output) = function_parts(text)?;
        return Some((Some(inputs), output));
    }
    if text.len() > 4096 || !text.contains("Callable") {
        return None;
    }
    for _ in 0..12 {
        text = text.trim().trim_matches(['\'', '"']);
        let union = split_top(text, '|');
        if union.len() > 1 {
            text = non_null(&union)?;
            continue;
        }
        let (path, args) = parts(text);
        match python_type_name(path) {
            "Callable" => {
                let [inputs, result] = args.as_slice() else {
                    return None;
                };
                let fields = match *inputs {
                    "..." => None,
                    fixed => Some(fixed.strip_prefix('[')?.strip_suffix(']')?),
                };
                return Some((fields, result));
            }
            "Optional" | "Annotated" | "ClassVar" | "Final" | "Required" | "NotRequired"
            | "ReadOnly" => {
                text = args.first()?;
            }
            "Union" => text = non_null(&args)?,
            _ => break,
        }
    }
    None
}

fn annotation(param: &Parameter) -> &str {
    if param.name.is_empty() {
        return &param.label;
    }
    param
        .label
        .split_once(':')
        .map_or("", |(_, ty)| ty.split('=').next().unwrap_or("").trim())
}

/// A source label is for display. Inspected annotations can also carry
/// expanded aliases and the defining module of a parameter type.
fn parameter_type<'a>(params: &'a [Parameter], annotations: &'a [String], index: usize) -> &'a str {
    annotations
        .get(index)
        .filter(|s| !s.is_empty())
        .map_or_else(|| annotation(&params[index]), String::as_str)
}

/// Request-local state. Open file changes and inspection refreshes can replace
/// any dependency, so no symbol value outlives the enclosing request.
struct Query<'a> {
    server: &'a Server,
    fuel: usize,
    depth: usize,
    frames: Vec<HashMap<Id, Ty>>,
    active: HashSet<(String, Span)>,
    cache: HashMap<(String, Span), Option<Ty>>,
}

impl<'a> Query<'a> {
    fn new(server: &'a Server) -> Self {
        Self {
            server,
            fuel: 512,
            depth: 0,
            frames: vec![],
            active: HashSet::new(),
            cache: HashMap::new(),
        }
    }

    fn symbol_type(&self, id: Id) -> Ty {
        let name = &self.server.symbol(&id).name;
        Value::new(name, Some(id), vec![])
    }

    fn plain(&self, name: &str) -> Ty {
        Value::new(name, self.server.builtin_type(name), vec![])
    }

    /// U annotations are paths through lexical imports. Resolve every
    /// component before consulting the final class. A missing import must
    /// never borrow the last word from the surrounding scope.
    fn imported_path<'b>(
        &self,
        uri: &str,
        offset: usize,
        mut parts: impl Iterator<Item = &'b str>,
    ) -> Option<Id> {
        let s = self.server;
        let index = s.documents.get(uri)?.index();
        let mut id = Id(uri.to_owned(), index.local(parts.next()?, offset)?);
        if s.binding(&id)?.dynamic {
            return None;
        }
        for (depth, part) in parts.enumerate() {
            if depth >= 32 {
                return None;
            }
            id = s.export(&s.module_of(&id)?, part)?;
        }
        Some(s.target(id))
    }

    fn named(&self, uri: &str, path: &str, offset: usize) -> Option<Id> {
        let s = self.server;
        let index = s.documents.get(uri)?.index();
        let name = path.rsplit('.').next()?;
        let class = |id: Id| {
            let id = s.target(id);
            s.symbol(&id).kind.is_type().then_some(id)
        };
        let module_class = |module: &str| {
            s.inspections
                .module(uri, module)
                .and_then(|m| s.export(m, name))
                .and_then(class)
        };
        if let Some((module, _)) = path.rsplit_once('.') {
            let python = uri.starts_with("python://");
            if python && python_type_namespace(module) {
                return s.builtin_type(primitive_name(name));
            }
            // A selective import such as use pkg.load can be the only
            // inspection of pkg, stored under the longer request key.
            if python && index.module_name.as_deref() == Some(module) {
                return index
                    .local(name, offset)
                    .and_then(|i| class(Id(uri.to_owned(), i)));
            }
            if let Some(id) = module_class(module) {
                return Some(id);
            }
            // Checked foreign types already carry their canonical module
            // name. Never replace an unavailable type with a local namesake.
            if !python {
                return None;
            }
            if let Some(id) = s
                .by_name(uri, module, offset)
                .and_then(|id| s.module_of(&id))
                .and_then(|m| s.export(&m, name))
                .and_then(class)
            {
                return Some(id);
            }
            // A sibling or a parent package may re-export the class.
            // Require the complete defining path in that case. Matching
            // only the last word can suggest an unrelated local class.
            let reexport = |owner: &str| {
                let idx = s.documents.get(owner)?.index();
                let mut names = idx.named(path);
                let first = names.next()?;
                let best = if idx.symbols[first].name == name {
                    first
                } else {
                    names
                        .find(|&i| idx.symbols[i].name == name)
                        .unwrap_or(first)
                };
                class(Id(owner.to_owned(), best))
            };
            if let Some(id) = reexport(uri) {
                return Some(id);
            }
            let mut prefix = module;
            for _ in 0..8 {
                prefix = prefix.rsplit_once('.')?.0;
                if let Some(id) = s.inspections.module(uri, prefix).and_then(reexport) {
                    return Some(id);
                }
            }
            return None;
        }
        if !uri.starts_with("python://") && u_types::reserved_class_name(name) {
            return s.builtin_type(primitive_name(name));
        }
        s.by_name(uri, name, offset)
            .and_then(class)
            .or_else(|| module_class(index.module_name.as_ref()?.split('.').next()?))
            .or_else(|| s.builtin_type(primitive_name(name)).and_then(class))
    }

    fn annotated(&self, id: &Id, text: &str, bind: &Bindings) -> Option<Ty> {
        self.parse(id, text, bind, 0)
    }

    fn parse(&self, id: &Id, text: &str, bind: &Bindings, depth: u8) -> Option<Ty> {
        let text = text.trim().trim_matches(['\'', '"']);
        if depth >= 12
            || text.len() > 4096
            || matches!(
                text,
                "" | "any" | "Any" | "typing.Any" | "never" | "None" | "NoneType" | "()" | "..."
            )
        {
            return None;
        }
        let python = id.0.starts_with("python://");
        if !python && let Some(inner) = text.strip_prefix('&') {
            let inner = match inner.trim() {
                ty @ ("any" | "()") => self.plain(ty),
                ty => self.parse(id, ty, bind, depth + 1)?,
            };
            return Some(Value::reference(inner));
        }
        if let Some((params, result)) = callback_parts(text, python) {
            let component = |part: &str| {
                if matches!(part, "None" | "NoneType" | "()") {
                    return self.plain("()");
                }
                self.parse(id, part, bind, depth + 1)
                    .unwrap_or_else(|| self.plain("any"))
            };
            let mut args = split_top(params.unwrap_or_default(), ',')
                .into_iter()
                .map(component)
                .collect::<Vec<_>>();
            args.push(component(result));
            let mut ty = Value::new("fn", None, args);
            if params.is_none() {
                Rc::make_mut(&mut ty).arity = Arity::OpenCallback;
            }
            return Some(ty);
        }
        let union = split_top(text, '|');
        let (path, args) = parts(text);
        // Only well-known Python annotation namespaces abbreviate a
        // qualified name. A path like lab.Optional names that export,
        // and lab.T cannot bind a local type variable called T.
        let qualified = path.contains('.') && !python;
        let name = if python { python_type_name(path) } else { path };
        if union.len() > 1 || name == "Union" {
            let alternatives = if union.len() > 1 { union } else { args };
            // Optional alternatives share one useful non-null receiver, while
            // distinct classes cannot safely be collapsed for navigation.
            return self.parse(id, non_null(&alternatives)?, bind, depth + 1);
        }
        if matches!(
            name,
            "Optional" | "Annotated" | "ClassVar" | "Final" | "Required" | "NotRequired"
        ) || python && name == "ReadOnly"
        {
            return self.parse(id, args.first()?, bind, depth + 1);
        }
        if matches!(name, "type" | "Type")
            && let Some(arg) = args.first()
        {
            let mut ty = self.parse(id, arg, bind, depth + 1)?;
            Rc::make_mut(&mut ty).callable = ty.symbol.clone();
            return Some(ty);
        }
        if let Some(bound) = bind.get(name) {
            return Some(bound.clone());
        }
        if python && matches!(name, "tuple" | "Tuple") {
            // A bare Python tuple is shorthand for tuple[Any, ...].
            // Only tuple[()] has a statically known length of zero.
            match args.as_slice() {
                [] => return Some(Value::repeated_tuple(self.plain("any"))),
                ["()"] => return Some(Value::new("tuple", None, vec![])),
                [item, "..."] => {
                    let ty = self
                        .parse(id, item, bind, depth + 1)
                        .unwrap_or_else(|| self.plain("any"));
                    return Some(Value::repeated_tuple(ty));
                }
                _ => (),
            }
        }
        if name == "Self" {
            return self
                .server
                .symbol(id)
                .parent
                .map(|i| self.symbol_type(Id(id.0.clone(), i)));
        }
        if name.is_empty() || name.contains([' ', '\n', '=']) {
            return None;
        }
        let at = self.server.symbol(id).selection.start;
        let symbol = if qualified {
            self.imported_path(&id.0, at, path.split('.'))
                .filter(|id| self.server.symbol(id).kind.is_type())
        } else {
            self.named(&id.0, path, at)
        };
        let canonical = symbol
            .as_ref()
            .map(|i| self.server.symbol(i).name.as_str())
            .unwrap_or_else(|| primitive_name(name));
        let truncated = canonical == "tuple" && args.len() >= 64;
        let args = args
            .into_iter()
            .map(|a| {
                self.parse(id, a, bind, depth + 1)
                    .unwrap_or_else(|| self.plain("any"))
            })
            .collect();
        if truncated {
            return Some(Value::tuple(args, true));
        }
        Some(Value::new(canonical, symbol, args))
    }

    fn generic_names(&self, id: &Id) -> &'a [String] {
        let doc = &self.server.documents[&id.0];
        doc.foreign
            .get(&id.1)
            .map(|d| d.type_parameters.as_slice())
            .or_else(|| doc.index().flow.generics.get(&id.1).map(Vec::as_slice))
            .unwrap_or_default()
    }

    /// Construction can use an initializer or variant as its call target.
    fn constructed_type(&self, called: &Ty, target: &Id) -> Option<Id> {
        if called.is_class() {
            return called.symbol.clone();
        }
        let sym = self.server.symbol(target);
        if sym.kind == Kind::EnumMember {
            return Some(Id(target.0.clone(), sym.parent?));
        }
        None
    }

    /// Match the checker's constructor signature. An initializer can
    /// introduce its own parameters in addition to the class's parameters.
    fn call_generics(
        &self,
        class: Option<&Id>,
        target: &Id,
        recv: Option<&Ty>,
    ) -> Cow<'a, [String]> {
        let local = self.generic_names(target);
        // An enum namespace, unlike an enum value, has no fixed payload
        // types. Infer those from the explicit inputs of e.g. Option.map.
        let owner = class.or_else(|| {
            let owner = recv.filter(|r| r.is_class())?.symbol.as_ref()?;
            (self.server.symbol(owner).kind == Kind::Enum).then_some(owner)
        });
        let Some(owner) = owner.filter(|id| *id != target) else {
            return Cow::Borrowed(local);
        };
        match (self.generic_names(owner), local) {
            ([], _) => Cow::Borrowed(local),
            (outer, []) => Cow::Borrowed(outer),
            (outer, _) => Cow::Owned([outer, local].concat()),
        }
    }

    fn skip_receiver(&self, target: &Id, recv: Option<&Ty>) -> usize {
        usize::from(recv.is_some_and(|r| {
            !r.is_class()
                && r.symbol
                    .as_ref()
                    .is_some_and(|owner| self.server.supplies_parameter(owner, target))
        }))
    }

    fn bindings(&self, recv: &Ty) -> Bindings {
        // A classmethod returning Self constructs an instance. Its methods
        // must be bound even when it was invoked through the class object.
        let instance = if recv.is_class() {
            Value::new(&recv.name, recv.symbol.clone(), recv.args.clone())
        } else {
            Value::deref_once(recv.clone())
        };
        let mut map = Bindings::from([("Self".to_owned(), instance)]);
        if let Some(id) = &recv.symbol {
            map.extend(
                self.generic_names(id)
                    .iter()
                    .cloned()
                    .zip(recv.args.iter().cloned()),
            );
        }
        map
    }

    fn value(&mut self, id: Id, offset: usize, recv: Option<Ty>) -> Option<Ty> {
        let s = self.server;
        let id = s.target(id);
        let doc = &s.documents[&id.0];
        let sym = s.symbol(&id);
        let flow = &doc.index().flow;
        if sym.kind == Kind::Field
            && recv.as_ref().is_some_and(|r| r.is_class())
            && sym
                .parent
                .and_then(|p| doc.foreign.get(&p))
                .is_some_and(|d| d.named_tuple)
        {
            // A NamedTuple class exposes descriptors. Only instances carry
            // the annotated field values.
            return None;
        }
        let bind = recv.as_ref().map(|r| self.bindings(r)).unwrap_or_default();
        if sym.ty.as_deref().is_none_or(|ty| ty == "any")
            && let Some(write) = doc.write(id.1, offset)
        {
            let Some(element) = &write.element else {
                return self.expr(&id.0, &write.value);
            };
            return self
                .project(
                    &id.0,
                    &Source::Value(write.value.clone(), false),
                    &element.path,
                )
                .filter(|value| value.name != "any")
                .or_else(|| self.checked(&id.0, &element.name));
        }
        if !sym.kind.is_type()
            && let Some(actual) = self.frames.iter().rev().find_map(|frame| frame.get(&id))
        {
            return Some(actual.clone());
        }
        if let Some(input) = flow.lambda_inputs.get(&id.1) {
            return self.lambda_input(&id, input);
        }
        if let Some(ty) = doc
            .foreign
            .get(&id.1)
            .and_then(|d| d.instance_type.as_ref())
            && let Some(mut instance) = self.annotated(&id, ty, &bind)
        {
            if sym.kind.is_function() {
                Rc::make_mut(&mut instance).callable = Some(id);
            }
            return Some(instance);
        }
        if sym.kind == Kind::Module {
            return Some(self.symbol_type(id));
        }
        if sym.kind == Kind::EnumMember && sym.params.is_empty() {
            return Some(self.symbol_type(Id(id.0, sym.parent?)));
        }
        if let Some(Some(owner)) = flow.python_receivers.get(&id.1) {
            let class = Id(id.0.clone(), *owner);
            if s.python_class(&class).is_some() {
                return Some(self.symbol_type(class));
            }
        }
        let is_type = sym.kind.is_type() || s.python_class(&id).is_some();
        if is_type || sym.kind.is_function() || sym.kind == Kind::EnumMember {
            let mut value = if is_type {
                self.symbol_type(id.clone())
            } else if sym.kind == Kind::Method
                && !id.0.starts_with("python://")
                && !doc.index().is_interface
                && let Some(owner) = recv.as_ref()
                && let Some(symbol) = &owner.symbol
            {
                // Keep the caller-visible form on the value itself. Later
                // projections can nest this method inside type arguments.
                let receiver = Receiver {
                    symbol: symbol.clone(),
                    class: owner.is_class(),
                    reference: owner.references != 0,
                    projected: None,
                    bindings: bind,
                };
                Value::new(&s.value_signature(Some(&receiver), &id), None, vec![])
            } else if Intrinsic::of(s, &id).is_some() {
                Value::new(&s.value_signature(None, &id), None, vec![])
            } else {
                Value::new(&sym.signature, None, vec![])
            };
            let f = Rc::get_mut(&mut value)?;
            f.callable = Some(id);
            f.receiver = recv;
            return Some(value);
        }
        if let Some(span) = &sym.initializer
            && flow.lambdas.contains_key(span)
        {
            let mut ty = self.expr(&id.0, span)?;
            Rc::make_mut(&mut ty).callable = Some(id);
            return Some(ty);
        }
        if let Some(ty) = sym
            .ty
            .as_deref()
            .and_then(|text| self.annotated(&id, text, &bind))
        {
            // An explicit anonymous fn annotation fixes the positional
            // projection, including for an alias of a named function.
            return Some(ty);
        }
        if let Some(span) = &sym.initializer {
            return self.expr(&id.0, span);
        }
        if let Some(&(tag, position)) = flow.patterns.get(&id.1) {
            let owner = self.expr(&id.0, flow.pattern_tags.get(&tag)?)?;
            let variant = self.pattern_variant(&id.0, tag, &owner)?;
            let param = s.symbol(&variant).params.get(position)?;
            return self.annotated(&variant, annotation(param), &self.bindings(&owner));
        }
        if let Some(binding) = flow.bindings.get(&id.1)
            && let Some(value) = self.project(&id.0, &binding.source, &binding.path)
            && value.name != "any"
        {
            return Some(value);
        }
        self.checked(&id.0, &sym.selection)
    }

    /// Public checked types omit module ownership, including inside generic
    /// arguments. Preserve the defining scope of a named callback input so
    /// a local class with the same spelling cannot capture its members.
    fn lambda_input(&mut self, id: &Id, input: &LambdaInput) -> Option<Ty> {
        let doc = &self.server.documents[&id.0];
        let span = &self.server.symbol(id).range;
        let checked = self.checked(&id.0, span);
        if matches!(
            doc.types.get(&(span.start, span.end)),
            Some(Type::Int | Type::Float | Type::Str | Type::Bool | Type::Union(_))
        ) {
            return checked;
        }
        self.lambda_context(id, input)
            .filter(|value| value.name != "any")
            .or(checked)
    }

    /// Recover missing information while editing and project inspected Python
    /// elements through native callbacks without importing anything.
    fn lambda_context(&mut self, id: &Id, input: &LambdaInput) -> Option<Ty> {
        let server = self.server;
        let doc = &server.documents[&id.0];
        if let Some((parent, field)) = &input.declared {
            let owner = Id(id.0.clone(), *parent);
            let annotation = server.symbol(&owner).ty.as_deref()?;
            return self.annotated(&owner, annotation.get(field.clone())?, &Bindings::new());
        }
        let (span, n) = input.call.as_ref()?;
        let Step::Call(callee, args) = doc.index().flow.steps.get(span)? else {
            return None;
        };
        let Argument::Single((label, lambda)) = args.get(*n)? else {
            return None;
        };
        let called = self.expr(&id.0, callee)?;
        let width = doc.index().flow.lambdas.get(lambda)?.0.len();
        // A Python factory can return a function which itself accepts a
        // callback. Its Callable annotation only defines positional slots.
        if called.callable.is_none()
            && let Some(fields) = called.callback_inputs()
        {
            let (mut args, n) = self.argument_slots(&id.0, args, Some(*n))?;
            let n = Self::supply_receiver(&called, None, &mut args, n);
            let n = if let Some(stored) = &called.stored {
                slot(&stored.params, n, label.as_deref())?
            } else {
                if args.iter().any(|(name, _)| name.is_some()) {
                    return None;
                }
                n
            };
            let nested = fields.get(n)?.callback_inputs()?;
            return (nested.len() == width).then(|| nested.get(input.position).cloned())?;
        }
        let target = self.callable_id(&called)?;
        let native = Intrinsic::of(server, &target);
        if let Some(kind @ (Intrinsic::Map | Intrinsic::Filter)) = native {
            let mut actuals = if called.chained.is_some()
                && matches!(
                    (kind, label.as_deref()),
                    (Intrinsic::Map, Some("function")) | (Intrinsic::Filter, Some("predicate"))
                ) {
                // Named callbacks can follow other options, including strict.
                self.argument_slots(&id.0, args, Some(*n))?.0
            } else {
                self.stream_slots(&id.0, kind, args, Some((*n, width)))?
            };
            Self::supply_receiver(&called, native, &mut actuals, 0);
            let inputs = self.stream_inputs(kind, &actuals)?;
            if inputs.len() != width {
                return None;
            }
            return inputs.get(input.position)?.1.clone();
        }
        if matches!(native, Some(Intrinsic::Sorted | Intrinsic::Extremum)) {
            if label.as_deref() != Some("key") || input.position != 0 {
                return None;
            }
            let mut actuals = self.arguments(&id.0, args)?;
            Self::supply_receiver(&called, native, &mut actuals, 0);
            return self.extremum_item(&actuals, false);
        }
        // An unchecked Python call, a union of overloads, or a spread
        // of unknown width cannot safely identify a callback signature.
        let metadata = server.documents[&target.0].foreign.get(&target.1);
        if metadata.is_some_and(|m| !m.signature_known || !m.overloads.is_empty()) {
            return None;
        }
        let (mut actuals, n) = self.argument_slots(&id.0, args, Some(*n))?;
        let n = Self::supply_receiver(&called, native, &mut actuals, n);
        let (actuals, n) = if let Some(adapter) = &called.adapter {
            adapter.forward(server, &actuals, Some(n))?
        } else {
            (actuals, n)
        };
        let label = &actuals.get(n)?.0;
        let mut recv = if called.callable.is_none() {
            Some(called.clone())
        } else {
            called.receiver.clone()
        };
        let unbound = recv.as_ref().is_some_and(|r| {
            r.is_class()
                && (metadata.is_some_and(|m| m.instance_method)
                    || server.qualified_method(r.symbol.as_ref(), &target))
        });
        let (n, args) = if unbound {
            let (None, first) = actuals.first()? else {
                return None;
            };
            recv = first.clone();
            (n.checked_sub(1)?, &actuals[1..])
        } else {
            (n, &actuals[..])
        };
        let skip = self.skip_receiver(&target, recv.as_ref());
        let params = server.symbol(&target).params.get(skip..)?;
        let annotations = metadata.map_or(&[][..], |m| m.annotations.as_slice());
        let signature = parameter_type(params, annotations, slot(params, n, label.as_deref())?);
        let (Some(fields), _) = callback_parts(signature, metadata.is_some())? else {
            return None;
        };
        let fields = split_top(fields, ',');
        if metadata.is_some() && fields.len() != width {
            return None;
        }
        let field = *fields.get(input.position)?;
        let mut bind = recv
            .as_ref()
            .filter(|r| {
                r.symbol
                    .as_ref()
                    .is_none_or(|owner| server.symbol(owner).kind != Kind::Module)
            })
            .map(|ty| self.method_bindings(called.receiver.as_ref(), &target, ty))
            .unwrap_or_default();
        let class = self.constructed_type(&called, &target);
        let names = &*self.call_generics(class.as_ref(), &target, recv.as_ref());
        if !names.is_empty() {
            if metadata.is_none() {
                for name in names {
                    bind.remove(name);
                }
            }
            for (i, (name, arg)) in args.iter().enumerate() {
                if i != n
                    && let Some(slot) = slot(params, i, name.as_deref())
                    && let Some(actual) = arg
                {
                    self.bind_template(
                        parameter_type(params, annotations, slot),
                        actual,
                        names,
                        &mut bind,
                        metadata.is_some(),
                    );
                }
            }
            for name in names {
                bind.entry(name.clone())
                    .or_insert_with(|| self.plain("any"));
            }
        }
        self.annotated(&target, field, &bind)
    }

    fn bind_template(
        &mut self,
        annotation: &str,
        actual: &Ty,
        names: &[String],
        bind: &mut Bindings,
        python: bool,
    ) {
        let Some((head, parts, depth)) =
            generic_pattern(annotation, 0, python, actual.name == "()")
        else {
            return;
        };
        let head = if python { python_type_name(head) } else { head };
        if matches!(head, "Iterable" | "Iterator")
            && let [pattern] = parts.as_slice()
        {
            // Strings and inspected iterables may have no type arguments.
            // A U dictionary yields pairs. Its Python copy yields keys.
            let item = if python && actual.name == "Dict" {
                actual.args.first().cloned()
            } else {
                self.element(actual, None)
            };
            if let Some(item) = item {
                bind_generic(pattern, &item, names, bind, depth + 1, python);
            } else if names.iter().any(|n| n == pattern) {
                bind.entry(pattern.to_string())
                    .or_insert_with(|| self.plain("any"));
            }
        } else if python
            && matches!(head, "tuple" | "Tuple")
            && let Some(tuple) = self.tuple_projection(actual)
        {
            bind_generic(annotation, &tuple, names, bind, 0, python)
        } else {
            bind_generic(annotation, actual, names, bind, 0, python)
        }
    }

    fn extremum_item(
        &mut self,
        args: &[(Option<String>, Option<Ty>)],
        with_default: bool,
    ) -> Option<Ty> {
        let mut inputs = args.iter().filter(|(name, _)| name.is_none()).peekable();
        let first = inputs.next()?.1.as_ref()?;
        let candidate = if inputs.peek().is_some() {
            first.clone()
        } else {
            self.element(first, None)?
        };
        let defaults = args
            .iter()
            .filter(|(name, _)| with_default && name.as_deref() == Some("default"));
        for (_, other) in inputs.chain(defaults) {
            if !Value::same_type(&candidate, other.as_ref()?) {
                return None;
            }
        }
        Some(candidate)
    }

    fn project(&mut self, uri: &str, source: &Source, mut path: &[Projection]) -> Option<Ty> {
        let array = |item| Value::new("Array", self.server.builtin_type("Array"), vec![item]);
        let mut value = match source {
            Source::Value(span, _) => {
                // Preserve the original slots of nested literals before
                // array inference joins their element types. Reading one
                // name should not resolve every other expression in a tuple.
                let doc = self.server.documents.get(uri)?;
                let flow = &doc.index().flow;
                let mut source = span;
                if let Some((&step, tail)) = path.split_first()
                    && let Some(field) = Self::checked_slot(doc, source, step)
                {
                    source = field;
                    path = tail;
                }
                while let Some((&step, tail)) = path.split_first()
                    && let Some(Step::Array(items) | Step::Tuple(items)) = flow.steps.get(source)
                {
                    let slice = step.select(items)?;
                    if matches!(step, Projection::Rest { .. }) {
                        return self.join(uri, slice, false).map(array);
                    }
                    source = slice.first()?;
                    path = tail;
                }
                self.expr(uri, source)?
            }
            Source::Iteration(span) => {
                let collection = self.expr(uri, span)?;
                self.element(&collection, None)?
            }
            Source::Exception(selector) => {
                // The local is an instance, not the class named by the
                // selector. A catch-all can also receive a U error string.
                let class = self.expr(uri, selector.as_ref()?)?;
                if !class.is_class() {
                    return None;
                }
                Value::new(&class.name, class.symbol.clone(), class.args.clone())
            }
            Source::Context(span) => {
                let manager = self.expr(uri, span)?;
                self.protocol(&manager, "__enter__", &[])?
            }
        };
        for &step in path {
            value = self.tuple_projection(&value).unwrap_or(value);
            // The checker records each binding when local inference only
            // has a prefix. A checked repetition can retain all its slots.
            if value.arity == Arity::TuplePrefix {
                return None;
            }
            let tuple = value.fixed_tuple();
            value = match step {
                Projection::Front(i) => self.element(&value, Some(i))?,
                Projection::FromEnd(distance) => {
                    let index = if tuple {
                        Some(value.args.len().checked_sub(distance)?)
                    } else {
                        None
                    };
                    self.element(&value, index)?
                }
                Projection::Rest { before, after } => {
                    let item = if tuple {
                        let middle = value
                            .args
                            .get(before..value.args.len().checked_sub(after)?)?;
                        let first = middle.first()?;
                        if !middle.iter().all(|item| Value::same_type(first, item)) {
                            return None;
                        }
                        first.clone()
                    } else {
                        self.element(&value, None)?
                    };
                    if item.name == "any" {
                        return None;
                    }
                    array(item)
                }
            };
        }
        Some(value)
    }

    /// Fall back to the compiler's answer for checked U expressions when the
    /// local flow cannot supply the type (for instance, a union of branches).
    fn checked(&self, uri: &str, span: &Span) -> Option<Ty> {
        let ty = self
            .server
            .documents
            .get(uri)?
            .types
            .get(&(span.start, span.end))?;
        self.checked_type(uri, span.start, ty, 0)
    }

    fn checked_type(&self, uri: &str, at: usize, ty: &Type, depth: u8) -> Option<Ty> {
        if depth > 12 {
            return None;
        }
        let child = |a: &Type| self.checked_type(uri, at, a, depth + 1);
        let (name, args) = match ty {
            Type::Int => ("int", vec![]),
            Type::Float => ("float", vec![]),
            Type::Bool => ("bool", vec![]),
            Type::Str => ("str", vec![]),
            Type::Array(item) => (
                "Array",
                vec![child(item).unwrap_or_else(|| self.plain("any"))],
            ),
            Type::Dict(key, value) => ("Dict", vec![child(key)?, child(value)?]),
            Type::Iterator(item) => ("Iterator", vec![child(item)?]),
            Type::Tuple(items) => {
                return Some(Value::tuple(
                    items.iter().take(64).map(child).collect::<Option<_>>()?,
                    items.len() > 64,
                ));
            }
            Type::Ref(item) if **item == Type::Any => {
                return Some(Value::reference(self.plain("any")));
            }
            Type::Ref(item) => return child(item).map(Value::reference),
            Type::Unit if depth > 0 => ("()", vec![]),
            Type::Callable(_) => {
                return self.stored_type(uri, at, std::slice::from_ref(ty), depth);
            }
            Type::Union(items) if items.iter().all(|item| matches!(item, Type::Callable(_))) => {
                return self.stored_type(uri, at, items, depth);
            }
            Type::Union(items) if items.iter().all(|item| matches!(item, Type::Iterator(_))) => {
                // Only iterator outputs can be projected this way. A union
                // of mutable arrays or dicts must keep distinct inputs.
                let mut seen = HashSet::new();
                let mut outputs = Vec::new();
                for item in items {
                    let Type::Iterator(output) = item else {
                        return None;
                    };
                    let alternatives = match output.as_ref() {
                        Type::Union(types) => types.as_slice(),
                        other => std::slice::from_ref(other),
                    };
                    for ty in alternatives {
                        if seen.insert(ty) {
                            outputs.push(ty.clone());
                        }
                    }
                }
                let projected = child(&Type::Union(outputs))?;
                let mut value = Value::new(
                    "Iterator",
                    self.server.builtin_type("Iterator"),
                    vec![projected],
                );
                Rc::make_mut(&mut value).union_label = Some(ty.to_string().into());
                return Some(value);
            }
            Type::Function { params, result } if params.len() <= 64 => {
                let mut args = params
                    .iter()
                    .map(|(_, value)| child(value).unwrap_or_else(|| self.plain("any")))
                    .collect::<Vec<_>>();
                args.push(child(result).unwrap_or_else(|| self.plain("any")));
                return Some(Value::new("fn", None, args));
            }
            Type::Named(name) => (name.split('#').next()?, vec![]),
            Type::Applied(name, args) => (
                name.split('#').next()?,
                args.iter().take(64).map(child).collect::<Option<_>>()?,
            ),
            Type::Union(_) => return Some(Value::new(&ty.to_string(), None, vec![])),
            _ => return None,
        };
        Some(Value::new(name, self.named(uri, name, at), args))
    }

    fn end(&mut self, uri: &str, token: usize) -> Option<Ty> {
        let index = self.server.documents.get(uri)?.index();
        let t = index.tokens.get(token)?;
        if let Some(&id) = index.declarations.get(&token) {
            return self.value(Id(uri.to_owned(), id), t.span.start, None);
        }
        if let Some(span) = index.flow.ending.get(&t.span.end)
            // A bare leaf at the end of a colon arm shares its endpoint
            // with the enclosing expression. In 'except ...: err.' the
            // receiver is err, not the value of the entire try expression.
            && (t.kind == TokenKind::Punct('}') || !matches!(index.flow.steps.get(span), Some(Step::Join(_))))
        {
            return self.expr(uri, span);
        }
        if t.kind == TokenKind::Punct(')')
            && let Some(&open) = index.pairs.get(&token)
        {
            // The compiler removes grouping parentheses from expression ranges.
            let start = index.tokens.get(open + 1)?.span.start;
            let end = index.tokens.get(token.checked_sub(1)?)?.span.end;
            if start < end {
                return self.expr(uri, &(start..end));
            }
        }
        self.expr(uri, &t.span)
    }

    fn receiver(&mut self, uri: &str, dot: usize) -> Option<Ty> {
        let index = self.server.documents.get(uri)?.index();
        if index.double_colon(dot) {
            let token = &index.tokens[dot - 2];
            if u_types::reserved_class_name(&token.text) && token.text != "Iterator" {
                let id = self.server.builtin_type(&token.text)?;
                return self.value(id, token.span.start, None);
            }
            return self.end(uri, dot - 2).filter(|ty| ty.is_class());
        }
        if index.type_tokens.contains(&dot) {
            // Type paths do not have expression nodes in the flow index.
            let mut start = dot.checked_sub(1)?;
            while start >= 2 && index.is_member(start) {
                start -= 2;
            }
            let at = index.tokens[start].span.start;
            let id =
                self.imported_path(uri, at, (start..dot).step_by(2).map(|i| index.token(i)))?;
            return self.value(id, at, None);
        }
        if let Some(span) = index.receivers.get(&(dot + 1)) {
            return self.expr(uri, span);
        }
        let previous = (0..dot)
            .rev()
            .find(|&i| index.tokens[i].kind != TokenKind::Comment)?;
        self.end(uri, previous)
    }

    fn pattern_variant(&self, uri: &str, tag: usize, owner: &Ty) -> Option<Id> {
        let index = self.server.documents[uri].index();
        let token = &index.tokens[tag];
        let variant = if !index.is_member(tag)
            && let Some(id) = self.server.by_name(uri, &token.text, token.span.start)
        {
            self.server.target(id)
        } else {
            self.server.member(owner.symbol.as_ref()?, &token.text)?
        };
        let symbol = self.server.symbol(&variant);
        (symbol.kind == Kind::EnumMember
            && owner
                .symbol
                .as_ref()
                .is_some_and(|id| id.0 == variant.0 && symbol.parent == Some(id.1)))
        .then_some(variant)
    }

    fn selected_member(&self, receiver: &Ty, name: &str) -> Option<Id> {
        let owner = receiver.symbol.as_ref()?;
        if !receiver.is_class()
            && let Some(class) = self.server.python_class(owner)
            && let Some(&field) = class.fields.get(name)
        {
            return Some(Id(owner.0.clone(), field));
        }
        let member = self.server.member(owner, name)?;
        self.server
            .visible_member(owner, receiver.is_class(), &member)
            .then_some(member)
    }

    fn expr(&mut self, uri: &str, span: &Span) -> Option<Ty> {
        if self.depth >= 42
            || self.fuel == 0
            || (self.fuel.is_multiple_of(64) && self.server.cancelled())
        {
            return None;
        }
        let key = (uri.to_owned(), span.clone());
        if self.frames.is_empty()
            && let Some(answer) = self.cache.get(&key)
        {
            return answer.clone();
        }
        if !self.active.insert(key.clone()) {
            return None;
        }
        self.depth += 1;
        self.fuel -= 1;
        let answer = self.walk(uri, span).or_else(|| self.checked(uri, span));
        self.depth -= 1;
        self.active.remove(&key);
        if self.frames.is_empty() {
            self.cache.insert(key, answer.clone());
        }
        answer
    }

    fn walk(&mut self, uri: &str, span: &Span) -> Option<Ty> {
        let s = self.server;
        let doc = s.documents.get(uri)?;
        let index = doc.index();
        let flow = &index.flow;
        if let Some((parameters, body)) = flow.lambdas.get(span) {
            let captures = self
                .frames
                .iter()
                .flat_map(|frame| frame.iter().map(|(id, ty)| (id.clone(), ty.clone())))
                .collect();
            let mut result = self
                .checked(uri, span)
                .filter(|ty| ty.name == "fn")
                .unwrap_or_else(|| Value::new("fn", None, vec![]));
            Rc::make_mut(&mut result).closure = Some(Closure {
                uri: uri.into(),
                parameters: parameters.clone(),
                body: body.clone(),
                captures,
            });
            return Some(result);
        }
        match flow.steps.get(span) {
            Some(Step::Member(target, name, qualified)) => {
                let token = index.before(span.end)?;
                let recv = if *qualified {
                    self.receiver(uri, token.checked_sub(1)?)?
                } else {
                    self.expr(uri, target)?
                };
                if let Some(id) = self.selected_member(&recv, name) {
                    return self.value(id, span.end, Some(recv));
                }
                let id = self.chain_function(uri, token, &recv)?;
                let mut called = self.value(id, span.end, None)?;
                Rc::make_mut(&mut called).chained = Some(recv);
                Some(called)
            }
            Some(Step::Call(callee, arguments)) => {
                let called = self.expr(uri, callee)?;
                if let Some((method, recv)) = self.record_method(&called) {
                    return self.record_call(uri, recv, method, arguments);
                }
                if arguments.len() > 1
                    && let Some(id) = &called.callable
                    && id.0 == "u://stdlib/python/python.ui"
                    && s.symbol(id).name == "asFunction"
                {
                    return self.projected_callback(uri, arguments);
                }
                let native = called.callable.as_ref().and_then(|id| Intrinsic::of(s, id));
                // A single substitution cannot model a qualified method over
                // different receiver types. Preserve the checker's joined
                // result, including a mapped iterator's element, without
                // widening any of the method's writable inputs. Sum also
                // uses a numeric promotion rule beyond its generic signature.
                let checked = doc.types.get(&(span.start, span.end));
                let prefer_checked = match (native, checked) {
                    (Some(Intrinsic::Sum), Some(_)) => true,
                    (Some(Intrinsic::Map), Some(Type::Iterator(item))) => {
                        matches!(item.as_ref(), Type::Union(_))
                    }
                    (_, Some(Type::Union(_))) => {
                        called.receiver.as_ref().is_some_and(|r| r.is_class())
                    }
                    _ => false,
                };
                if prefer_checked {
                    return self.checked(uri, span);
                }
                let mut args = match native {
                    Some(kind @ (Intrinsic::Map | Intrinsic::Filter)) => {
                        self.stream_slots(uri, kind, arguments, None)
                    }
                    _ => self.arguments(uri, arguments),
                };
                if let Some(items) = args.as_mut() {
                    Self::supply_receiver(&called, native, items, 0);
                }
                let result = self.invoke_known(&called, args.as_deref());
                if matches!(
                    native,
                    Some(Intrinsic::Map | Intrinsic::Filter | Intrinsic::Iter)
                ) && result
                    .as_ref()
                    .is_some_and(|ty| ty.args.first().is_some_and(|item| item.name == "any"))
                {
                    // The checker can join heterogeneous tuple elements and
                    // branches into a union when local flow has no single item.
                    return self.checked(uri, span).or(result);
                }
                result
            }
            Some(Step::Index(target, key, position)) => {
                if let Some(n) = position
                    && let Ok(i) = usize::try_from(n.unsigned_abs())
                    && let Some(field) = Self::checked_slot(
                        doc,
                        target,
                        if *n < 0 {
                            Projection::FromEnd(i)
                        } else {
                            Projection::Front(i)
                        },
                    )
                {
                    return self.expr(uri, field);
                }
                // Indexing dereferences its receiver, never its elements.
                // A slice of &[T] is [T], while indexing [&T] yields &T.
                let recv = Value::deref_once(self.expr(uri, target)?);
                if let Some(keys) = self.typed_keys(&recv) {
                    let name = self.literal_key(uri, key)?;
                    return self.key_type(&recv, keys.get(&name)?);
                }
                if recv.dict_view() {
                    return None;
                }
                let recv = self.tuple_projection(&recv).unwrap_or(recv);
                let slice = matches!(flow.steps.get(key), Some(Step::Slice(_)));
                let arg = if slice {
                    Some(self.plain("slice"))
                } else {
                    self.expr(uri, key)
                };
                if recv
                    .symbol
                    .as_ref()
                    .is_some_and(|id| id.0.starts_with("python://"))
                {
                    return self.protocol(&recv, "__getitem__", &[(None, arg)]);
                }
                if slice {
                    if recv.name == "tuple" {
                        if let Some(Step::Slice(Some(bounds))) = flow.steps.get(key) {
                            return recv.tuple_slice(*bounds);
                        }
                        return recv.common_item().cloned().map(Value::repeated_tuple);
                    }
                    return matches!(recv.name.as_str(), "Array" | "str").then_some(recv);
                }
                if recv.name == "Dict" {
                    return recv.args.get(1).cloned();
                }
                if recv.name == "tuple"
                    && arg.is_some_and(|ty| matches!(ty.name.as_str(), "float" | "str"))
                {
                    return None;
                }
                let position = match *position {
                    Some(n) if n < 0 && recv.arity == Arity::TuplePrefix => return None,
                    Some(n) if n < 0 && recv.fixed_tuple() => Some(
                        recv.args
                            .len()
                            .checked_sub(usize::try_from(n.unsigned_abs()).ok()?)?,
                    ),
                    Some(n) => usize::try_from(n).ok(),
                    None => None,
                };
                self.element(&recv, position)
            }
            Some(Step::Integer(_)) => Some(self.plain("int")),
            Some(Step::Binary(op, left, right) | Step::Compound(op, left, right)) => {
                let lhs = self.expr(uri, left);
                let rhs = self.expr(uri, right);
                if let Some(a) = &lhs
                    && a.sequence_operator(*op, rhs.as_ref())
                {
                    return self.sequence(doc, span, *op, (left, a), (right, rhs.as_ref()?));
                }
                self.binary(*op, lhs, rhs)
            }
            Some(Step::ComparisonChain(first, rest)) => {
                // Each link uses adjacent operands, never the previous
                // result. A falsey intermediate mask can itself be returned.
                if rest.len() > 64 {
                    return self.checked(uri, span);
                }
                let mut left = self.expr(uri, first);
                let mut result: Option<Ty> = None;
                for (op, next) in rest {
                    let right = self.expr(uri, next);
                    let link = match op {
                        ComparisonOp::Binary(op) => self.binary(*op, left, right.clone())?,
                        ComparisonOp::In | ComparisonOp::NotIn => self.plain("bool"),
                    };
                    if result
                        .as_ref()
                        .is_some_and(|prev| !Value::same_type(prev, &link))
                    {
                        return self.checked(uri, span);
                    }
                    result = Some(link);
                    left = right;
                }
                result
            }
            Some(Step::Unary(op, arg)) => {
                let recv = self.expr(uri, arg)?;
                match op {
                    UnaryOp::Neg => self
                        .protocol(&recv, "__neg__", &[])
                        .or_else(|| self.checked(uri, span))
                        .or_else(|| self.u_operator(&recv, "Neg", "neg", &[])),
                    UnaryOp::Invert => self
                        .protocol(&recv, "__invert__", &[])
                        .or_else(|| self.checked(uri, span))
                        .or_else(|| self.u_operator(&recv, "Invert", "invert", &[])),
                    UnaryOp::Not => self
                        .checked(uri, span)
                        .or_else(|| self.u_operator(&recv, "Not", "not", &[])),
                    UnaryOp::Ref => Some(Value::reference(recv)),
                    UnaryOp::Deref => Some(Value::deref_once(recv)),
                }
            }
            // The U literal () crosses the bridge as Python None. A Python
            // tuple[()] annotation, in contrast, has a known zero arity.
            Some(Step::Tuple(items)) if items.is_empty() => Some(self.plain("()")),
            Some(Step::Tuple(items)) => {
                let args = items
                    .iter()
                    .take(64)
                    .map(|item| self.expr(uri, item).unwrap_or_else(|| self.plain("any")))
                    .collect();
                Some(Value::tuple(args, items.len() > 64))
            }
            Some(Step::Array(items)) => {
                let item = self.collection_type(uri, span, items, 0);
                Some(Value::new("Array", s.builtin_type("Array"), vec![item]))
            }
            Some(Step::Generator(item)) => {
                let item = self.expr(uri, item).unwrap_or_else(|| self.plain("any"));
                Some(Value::new(
                    "Iterator",
                    s.builtin_type("Iterator"),
                    vec![item],
                ))
            }
            Some(Step::Dict(key, item)) => {
                let args = vec![
                    self.collection_type(uri, span, key, 0),
                    self.collection_type(uri, span, item, 1),
                ];
                Some(Value::new("Dict", s.builtin_type("Dict"), args))
            }
            Some(Step::Join(items)) => self.join(uri, items, false).or_else(|| {
                let ty = self.checked(uri, span)?;
                Some(self.stored_origins(uri, ty, items))
            }),
            Some(Step::Never) => Some(self.plain("never")),
            Some(Step::Interpolated) => Some(self.plain("str")),
            Some(Step::Membership) => Some(self.plain("bool")),
            Some(Step::Slice(_)) => Some(self.plain("slice")),
            Some(Step::Ellipsis) => Some(self.plain("ellipsis")),
            None => {
                let i = index.first(span.start);
                let t = index.tokens.get(i)?;
                if t.span.end > span.end {
                    return None;
                }
                match t.kind {
                    TokenKind::Ident => {
                        if matches!(t.text.as_str(), "self" | "super") {
                            let owner = s.self_owner(uri, t.span.start)?;
                            if t.text == "super" {
                                return Some(self.symbol_type(s.superclass(&owner)?));
                            }
                            let actual =
                                self.frames.iter().rev().find_map(|frame| frame.get(&owner));
                            return Some(
                                actual.cloned().unwrap_or_else(|| self.symbol_type(owner)),
                            );
                        }
                        if index.is_member(i) {
                            let recv = self.receiver(uri, i - 1)?;
                            let id = self.selected_member(&recv, &t.text)?;
                            return self.value(id, t.span.start, Some(recv));
                        }
                        let id = s.by_name(uri, &t.text, t.span.start)?;
                        self.value(id, t.span.start, None)
                    }
                    TokenKind::String => Some(self.plain("str")),
                    TokenKind::Number => Some(self.plain(if t.text.contains(['.', 'e', 'E']) {
                        "float"
                    } else {
                        "int"
                    })),
                    TokenKind::Keyword if matches!(t.text.as_str(), "true" | "false") => {
                        Some(self.plain("bool"))
                    }
                    _ => None,
                }
            }
        }
    }

    fn collection_type(&mut self, uri: &str, span: &Span, items: &[Span], slot: usize) -> Ty {
        // A heterogeneous collection must not inherit the first item's
        // members. Use the checker's union, or remain dynamic if incomplete.
        if let Some(value) = self.join(uri, items, false) {
            return value;
        }
        self.checked(uri, span)
            .and_then(|result| result.args.get(slot).cloned())
            .map(|ty| self.stored_origins(uri, ty, items))
            .unwrap_or_else(|| self.plain("any"))
    }

    fn join(&mut self, uri: &str, spans: &[Span], explicit_returns: bool) -> Option<Ty> {
        if spans.len() > 64 {
            return None;
        }
        let mut result: Option<Ty> = None;
        for span in spans {
            let Some(ty) = self.expr(uri, span) else {
                // The body of a function with explicit returns may have no
                // fall-through value. Unknown collection entries are different.
                if explicit_returns {
                    continue;
                }
                return None;
            };
            if let Some(prev) = &result {
                // An arm ending in raise cannot contribute a result. Keep
                // never if every branch exits so outer joins see it too.
                if ty.name == "never" && ty.symbol.is_none() {
                    continue;
                }
                if (prev.name != "never" || prev.symbol.is_some()) && !Value::same_type(prev, &ty) {
                    return None;
                }
            }
            result = Some(ty)
        }
        result
    }

    fn arguments(&mut self, uri: &str, args: &[Argument]) -> Option<Arguments> {
        self.argument_slots(uri, args, None).map(|(items, _)| items)
    }

    /// Position a direct callback in the same expanded argument list used
    /// for the result type. Skip the callback itself while finding its inputs.
    fn argument_slots(
        &mut self,
        uri: &str,
        args: &[Argument],
        callback: Option<usize>,
    ) -> Option<(Arguments, usize)> {
        let index = self.server.documents[uri].index();
        let mut result = Vec::new();
        let mut position = 0;
        // Unknown expansion length cannot bind subsequent arguments by
        // position. Preserve explicit result annotations but do not pick an
        // overload or evaluate a default from a partially known call.
        if args.len() > 64 {
            return None;
        }
        for (i, arg) in args.iter().enumerate() {
            let items = match arg {
                Argument::Single((label, _)) if callback == Some(i) => {
                    position = result.len();
                    if position >= 64 {
                        return None;
                    }
                    result.push((label.clone(), None));
                    continue;
                }
                Argument::Single(item) => std::slice::from_ref(item),
                Argument::Expanded(items) => items.as_slice(),
                Argument::Dynamic(Spread::Keyword, _) => return None,
                Argument::Dynamic(Spread::Positional, span) => {
                    let ty = self.expr(uri, span)?;
                    let ty = self.tuple_projection(&ty).unwrap_or(ty);
                    if !ty.fixed_tuple() || result.len() + ty.args.len() > 64 {
                        return None;
                    }
                    result.extend(ty.args.iter().map(|ty| (None, Some(ty.clone()))));
                    continue;
                }
            };
            if result.len() + items.len() > 64 {
                return None;
            }
            for (name, span) in items {
                let mut ty = self.expr(uri, span);
                if let Some(actual) = ty.as_mut()
                    && let Some(token) = index.tokens.get(index.first(span.start))
                    && token.span == *span
                    && token.text.len() <= 128
                    && matches!(
                        token.kind,
                        TokenKind::Number | TokenKind::String | TokenKind::Keyword
                    )
                {
                    Rc::make_mut(actual).literal = if token.kind == TokenKind::String {
                        string_literal(&token.text)
                    } else {
                        Some(token.text.clone())
                    };
                }
                result.push((name.clone(), ty));
            }
        }
        Some((result, position))
    }

    fn call_args(&mut self, uri: &str, callee: usize) -> Option<Arguments> {
        let flow = &self.server.documents.get(uri)?.index().flow;
        self.arguments(uri, flow.call_arguments(callee)?)
    }

    /// Read only the fixed slots of an inspected tuple subclass. Resolve its
    /// base lazily at the operation that needs it, so recursive annotations
    /// never recursively expand the enclosing class.
    fn tuple_projection(&self, value: &Ty) -> Option<Ty> {
        if value.is_class() {
            return None;
        }
        if let Some(hint) = &value.tuple_hint {
            return Some(hint.clone());
        }
        let id = value.symbol.as_ref()?;
        if !id.0.starts_with("python://") {
            return None;
        }
        let class = self.server.documents.get(&id.0)?.foreign.get(&id.1)?;
        let base = class.tuple_shape.as_ref()?;
        let mut bindings = self.bindings(value);
        for parameter in &class.type_parameters {
            bindings
                .entry(parameter.clone())
                .or_insert_with(|| self.plain("any"));
        }
        self.annotated(id, base, &bindings)
            .filter(|ty| ty.fixed_tuple() && (1..=64).contains(&ty.args.len()))
    }

    fn element(&mut self, recv: &Ty, position: Option<usize>) -> Option<Ty> {
        if self.typed_keys(recv).is_some() {
            return Some(self.plain("str"));
        }
        if recv.dict_view() {
            return recv.args.first().cloned();
        }
        let server = self.server;
        let item = |ty: &Ty| match ty.name.as_str() {
            "str" => Some(ty.clone()),
            "Dict" => Some(Value::new("tuple", None, ty.args.clone())),
            "tuple" if ty.arity == Arity::RepeatedTuple => ty.args.first().cloned(),
            "tuple" => match position {
                Some(n) => ty.args.get(n).cloned(),
                None => ty.common_item().cloned(),
            },
            _ if Self::stream_cursor(server, ty) => ty.args.first().cloned(),
            "Array" | "Iterable" | "Set" | "set" | "frozenset" | "Collection" => {
                ty.args.first().cloned()
            }
            _ => None,
        };
        if let Some(ty) = item(recv) {
            return Some(ty);
        }
        if let Some(tuple) = self.tuple_projection(recv) {
            return item(&tuple);
        }
        let source = recv.symbol.as_ref()?;
        if source.0.starts_with("python://") {
            if let Some(iter) = self.protocol(recv, "__iter__", &[])
                && let Some(ty) = item(&iter).or_else(|| self.protocol(&iter, "__next__", &[]))
            {
                return Some(ty);
            }
            let int = self.plain("int");
            return self
                .protocol(recv, "__next__", &[])
                .or_else(|| self.protocol(recv, "__getitem__", &[(None, Some(int))]));
        }
        if let Some(iter) = self.protocol(recv, "iter", &[])
            && let Some(element) = item(&iter)
        {
            return Some(element);
        }
        let option = self.u_operator(recv, "Iterator", "next", &[])?;
        (option.name == "Option").then(|| option.args.first().cloned())?
    }

    fn protocol(
        &mut self,
        recv: &Ty,
        method: &str,
        args: &[(Option<String>, Option<Ty>)],
    ) -> Option<Ty> {
        let id = self.server.member(recv.symbol.as_ref()?, method)?;
        let position = self.server.symbol(&id).selection.start;
        let function = self.value(id, position, Some(recv.clone()))?;
        self.invoke(&function, args)
    }

    fn u_operator(
        &mut self,
        recv: &Ty,
        interface: &str,
        method: &str,
        args: &[(Option<String>, Option<Ty>)],
    ) -> Option<Ty> {
        let id = recv.symbol.as_ref()?;
        if id.0.starts_with("u://")
            || self
                .server
                .ancestors(id)
                .iter()
                .any(|i| self.server.symbol(i).name == interface)
        {
            self.protocol(recv, method, args)
        } else {
            None
        }
    }

    fn operator_names(op: BinaryOp) -> (&'static str, &'static str, &'static str) {
        use BinaryOp::*;
        match op {
            Add => ("add", "radd", "Add"),
            Sub => ("sub", "rsub", "Sub"),
            Mul => ("mul", "rmul", "Mul"),
            Div => ("truediv", "rtruediv", "Div"),
            FloorDiv => ("floordiv", "rfloordiv", "FloorDiv"),
            BitAnd => ("and", "rand", "BitAnd"),
            BitOr => ("or", "ror", "BitOr"),
            BitXor => ("xor", "rxor", "BitXor"),
            Shl => ("lshift", "rlshift", "Shl"),
            Shr => ("rshift", "rrshift", "Shr"),
            Rem => ("mod", "rmod", "Rem"),
            Pow => ("pow", "rpow", "Pow"),
            MatMul => ("matmul", "rmatmul", "MatMul"),
            Eq => ("eq", "eq", "Eq"),
            Ne => ("ne", "ne", "Eq"),
            Lt => ("lt", "gt", "Ord"),
            Le => ("le", "ge", "Ord"),
            Gt => ("gt", "lt", "Ord"),
            Ge => ("ge", "le", "Ord"),
            And => ("and", "rand", "And"),
            Or => ("or", "ror", "Or"),
        }
    }

    fn binary(&mut self, op: BinaryOp, left: Option<Ty>, right: Option<Ty>) -> Option<Ty> {
        use BinaryOp::*;
        let (method, reverse, interface) = Self::operator_names(op);
        for (receiver, other, name) in [(&left, &right, method), (&right, &left, reverse)] {
            if let Some(recv) = receiver
                && recv
                    .symbol
                    .as_ref()
                    .is_some_and(|id| id.0.starts_with("python://"))
                && let Some(ty) =
                    self.protocol(recv, &format!("__{name}__"), &[(None, other.clone())])
            {
                return Some(ty);
            }
        }
        let recv = left?;
        if recv
            .symbol
            .as_ref()
            .is_some_and(|id| id.0.starts_with("python://"))
            || right
                .as_ref()
                .and_then(|r| r.symbol.as_ref())
                .is_some_and(|id| id.0.starts_with("python://"))
        {
            return None;
        }
        if op == Mul && recv.name == "int" && right.as_ref().is_none_or(|ty| ty.name == "any") {
            // An unknown right operand could itself be a sequence.
            return None;
        }
        if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
            // Uninspected dynamic operands have no proven comparison type.
            // Let the checker handle native expressions without metadata.
            if [&recv, right.as_ref()?].into_iter().all(|value| {
                value
                    .symbol
                    .as_ref()
                    .is_some_and(|id| !self.server.documents[&id.0].index().is_interface)
            }) {
                return Some(self.plain("bool"));
            }
            return None;
        }
        if let Some(rhs) = &right {
            if matches!(op, BitAnd | BitOr | BitXor | Shl | Shr)
                && matches!(recv.name.as_str(), "int" | "float" | "bool")
            {
                return (recv.name == rhs.name
                    && (recv.name == "int" || recv.name == "bool" && !matches!(op, Shl | Shr)))
                .then_some(recv);
            }
            if matches!(recv.name.as_str(), "int" | "float")
                && matches!(rhs.name.as_str(), "int" | "float")
            {
                return Some(self.plain(if recv.name == "float" || rhs.name == "float" {
                    "float"
                } else {
                    "int"
                }));
            }
        }
        self.u_operator(&recv, interface, Self::u_method(op), &[(None, right)])
    }

    fn u_method(op: BinaryOp) -> &'static str {
        use BinaryOp::*;
        match op {
            Div => "div",
            FloorDiv => "floorDiv",
            MatMul => "matMul",
            BitAnd => "bitAnd",
            BitOr => "bitOr",
            BitXor => "bitXor",
            Shl => "shl",
            Shr => "shr",
            Rem => "rem",
            Ne => "eq",
            _ => Self::operator_names(op).0,
        }
    }

    fn callable_id(&self, value: &Ty) -> Option<Id> {
        if value.references != 0 {
            return None;
        }
        let s = self.server;
        if let Some(id) = &value.callable {
            return match s.symbol(id).kind {
                Kind::Class if !id.0.starts_with("python://") => {
                    Some(s.member(id, "init").unwrap_or_else(|| id.clone()))
                }
                Kind::Enum | Kind::TypeParameter | Kind::Interface => None,
                _ => Some(id.clone()),
            };
        }
        let class = value.symbol.as_ref()?;
        if class.0.starts_with("python://") || s.python_class(class).is_some() {
            return s.python_call(class);
        }
        s.ancestors(class).into_iter().find_map(|id| {
            let &n = s.documents[&id.0].index().flow.call_operators.get(&id.1)?;
            Some(Id(id.0, n))
        })
    }

    fn invoke(&mut self, called: &Ty, args: &[(Option<String>, Option<Ty>)]) -> Option<Ty> {
        self.invoke_known(called, Some(args))
    }

    fn invoke_known(
        &mut self,
        called: &Ty,
        args: Option<&[(Option<String>, Option<Ty>)]>,
    ) -> Option<Ty> {
        // Nested generic callbacks can call one another without visiting
        // another indexed expression, so bound them independently as well.
        if called.references != 0 || self.depth >= 42 || self.fuel == 0 {
            return None;
        }
        self.depth += 1;
        self.fuel -= 1;
        let result = self.invoke_inner(called, args.unwrap_or_default(), args.is_some());
        self.depth -= 1;
        result
    }

    /// The callee sees a single local collection for all variadic
    /// arguments. Keep its item type only when every supplied item agrees.
    fn bind_local(&self, frame: &mut Frame, id: Id, kind: ParameterKind, arg: Option<&Ty>) {
        if matches!(
            kind,
            ParameterKind::VarPositional | ParameterKind::VarKeyword
        ) {
            let item = arg
                .filter(|value| {
                    frame
                        .get(&id)
                        .and_then(|old| old.args.last())
                        .is_none_or(|old| Value::same_type(old, value))
                })
                .cloned()
                .unwrap_or_else(|| self.plain("any"));
            let collection = if kind == ParameterKind::VarPositional {
                Value::new("Array", self.server.builtin_type("Array"), vec![item])
            } else {
                Value::new(
                    "Dict",
                    self.server.builtin_type("Dict"),
                    vec![self.plain("str"), item],
                )
            };
            frame.insert(id, collection);
        } else if let Some(arg) = arg {
            frame.insert(id, arg.clone());
        }
    }

    fn invoke_inner(
        &mut self,
        called: &Ty,
        args: &[(Option<String>, Option<Ty>)],
        known: bool,
    ) -> Option<Ty> {
        let server = self.server;
        if let Some(adapter) = &called.adapter {
            if !known {
                return None;
            }
            let (actuals, _) = adapter.forward(server, args, None)?;
            return self.invoke(&adapter.target, &actuals);
        }
        if let Some(c) = &called.closure {
            let mut frame = c.captures.clone();
            let doc = &server.documents[&c.uri];
            for (n, (name, arg)) in args.iter().enumerate() {
                let param = match name {
                    Some(name) => c
                        .parameters
                        .iter()
                        .find(|&&i| doc.index().symbols[i].name == *name),
                    None => c.parameters.get(n),
                };
                if let (Some(param), Some(actual)) = (param, arg) {
                    frame.insert(Id(c.uri.clone(), *param), actual.clone());
                }
            }
            self.frames.push(frame);
            let result = called
                .callable
                .as_ref()
                .and_then(|id| doc.index().flow.returns.get(&id.1))
                .and_then(|returns| self.join(&c.uri, returns, true))
                .or_else(|| self.expr(&c.uri, &c.body));
            self.frames.pop();
            return result;
        }
        if called.name == "fn" && called.callable.is_none() {
            if called
                .stored
                .as_ref()
                .is_some_and(|form| form.checked_result)
            {
                return None;
            }
            return called.args.last().cloned();
        }
        let id = self.callable_id(called)?;
        // An async Python call creates a coroutine. Only the bridge
        // declaration consumes it here, never a local namesake.
        if id.0 == "u://stdlib/python/python.ui" && server.symbol(&id).name == "runAsync" {
            let [(label, Some(value))] = args else {
                return None;
            };
            if !known || !matches!(label.as_deref(), None | Some("awaitable")) {
                return None;
            }
            // A user-defined class called Coroutine may be unrelated.
            if value.name == "Coroutine" && value.symbol.is_none() && value.args.len() == 3 {
                return value.args.last().cloned();
            }
            return None;
        }
        // The bridge keeps the caller-visible slots and delegates to the
        // original callable, including bound receivers and generic results.
        if id.0 == "u://stdlib/python/python.ui" && server.symbol(&id).name == "asFunction" {
            let [(None, Some(value))] = args else {
                return None;
            };
            return (known && (value.name == "fn" || self.callable_id(value).is_some()))
                .then(|| value.clone());
        }
        match Intrinsic::of(server, &id) {
            Some(Intrinsic::Convert | Intrinsic::ConvertInt) => {
                return Some(self.plain(&server.symbol(&id).name));
            }
            Some(Intrinsic::Abs) => {
                // Host __abs__ may return an unrelated type.
                let [(None, Some(value))] = args else {
                    return None;
                };
                return (matches!(value.name.as_str(), "int" | "float")
                    && value.symbol == server.builtin_type(&value.name))
                .then(|| self.plain(&value.name));
            }
            Some(Intrinsic::DictGet) => {
                // The one-argument form is dynamic. Preserve an exact receiver
                // for matching values, otherwise use the checker's union.
                let [(None, _), (None, Some(fallback))] = args else {
                    return None;
                };
                let stored = called.receiver.as_ref()?.args.get(1)?;
                return Value::same_type(stored, fallback).then(|| stored.clone());
            }
            Some(
                kind @ (Intrinsic::Map | Intrinsic::Filter | Intrinsic::Next | Intrinsic::Iter),
            ) => {
                return self.stream_result(kind, args, known);
            }
            Some(Intrinsic::Zip) => {
                // Each input supplies one independent column, including
                // Python iterators and dictionaries. strict is never a column.
                let mut columns = Vec::new();
                for (_, value) in args.iter().filter(|(name, _)| name.is_none()) {
                    let column = value
                        .as_ref()
                        .and_then(|ty| self.element(ty, None))
                        .unwrap_or_else(|| self.plain("any"));
                    columns.push(column);
                }
                let row = if !known {
                    self.plain("any")
                } else if columns.is_empty() {
                    self.plain("()")
                } else {
                    Value::new("tuple", None, columns)
                };
                return Some(Value::new(
                    "Iterator",
                    server.builtin_type("Iterator"),
                    vec![row],
                ));
            }
            Some(Intrinsic::Extremum) => {
                // The key only determines order. The result is an original
                // value or the default, and distinct types need a checker join.
                if !known {
                    return None;
                }
                return self.extremum_item(args, true);
            }
            _ => (),
        }
        let sym = server.symbol(&id);
        let doc = &server.documents[&id.0];
        let meta = doc.foreign.get(&id.1);
        let class = self.constructed_type(called, &id);
        let mut recv = if called.callable.is_none() {
            Some(called)
        } else {
            called.receiver.as_ref()
        };
        let unbound = recv.is_some_and(|r| {
            r.is_class()
                && (meta.is_some_and(|m| m.instance_method)
                    || server.qualified_method(r.symbol.as_ref(), &id))
        });
        let args = if unbound {
            recv = args.first().and_then(|(_, arg)| arg.as_ref()).or(recv);
            args.get(1..).unwrap_or_default()
        } else {
            args
        };
        let mut bind = recv
            .filter(|r| {
                r.symbol
                    .as_ref()
                    .is_none_or(|id| server.symbol(id).kind != Kind::Module)
            })
            .map(|r| self.method_bindings(called.receiver.as_ref(), &id, r))
            .unwrap_or_default();
        let overload = meta.filter(|_| known).and_then(|m| {
            let n = self.rank(&id, args, false)?;
            m.overloads.get(n)
        });
        let skip = self.skip_receiver(&id, recv);
        let params = overload.map_or(sym.params.get(skip..).unwrap_or_default(), |o| &o.params);
        let annotations = overload
            .map(|o| o.annotations.as_slice())
            .or_else(|| meta.map(|m| m.annotations.as_slice()))
            .unwrap_or_default();
        let names = &*self.call_generics(class.as_ref(), &id, recv);
        // TypedDict construction uses dict's dynamic calling convention.
        // Infer type variables only from known, explicitly supplied keys.
        if known
            && !names.is_empty()
            && let Some(keys) = server.typed_dict(&id)
        {
            for (label, value) in args {
                if let (Some(label), Some(actual)) = (label, value)
                    && let Some(field) = keys.get(label)
                {
                    self.bind_template(&field.annotation, actual, names, &mut bind, true);
                }
            }
        }
        // Method type parameters can shadow their class's type parameters.
        if class.is_none() && meta.is_none() {
            for name in names {
                bind.remove(name);
            }
        }
        let mut frame = Frame::new();
        let mut identity = None;
        if let Some(recv) = recv
            && let Some(owner) = &recv.symbol
        {
            frame.insert(owner.clone(), recv.clone());
        }
        let dynamic = doc.index().flow.returns.get(&id.1);
        let defaults = doc.index().flow.defaults.get(&id.1).filter(|_| known);
        let mut supplied = HashSet::new();
        for (n, (label, arg)) in args.iter().enumerate() {
            let Some(i) = slot(params, n, label.as_deref()) else {
                continue;
            };
            if defaults.is_some() {
                supplied.insert(i);
            }
            let param = &params[i];
            if (dynamic.is_some() || defaults.is_some())
                && let Some(pid) = doc.index().named(&param.name).find(|&p| {
                    let a = &doc.index().symbols[p];
                    a.parent == Some(id.1) && a.kind == Kind::Parameter
                })
            {
                self.bind_local(&mut frame, Id(id.0.clone(), pid), param.kind, arg.as_ref());
            }
            let Some(actual) = arg else { continue };
            if !names.is_empty() {
                self.bind_template(
                    parameter_type(params, annotations, i),
                    actual,
                    names,
                    &mut bind,
                    meta.is_some(),
                );
            }
            if meta.and_then(|def| def.return_parameter.as_ref()) == Some(&param.name) {
                identity = Some(actual.clone())
            }
        }
        if let Some(defaults) = defaults {
            // A default is an expression in the callee, evaluated against
            // earlier arguments (including defaults) and the bound receiver.
            self.frames.push(frame);
            for (slot, pid, span) in defaults.iter().take(64) {
                let Some(i) = slot.checked_sub(skip) else {
                    continue;
                };
                if !supplied.contains(&i)
                    && let Some(param) = params.get(i)
                    && let Some(actual) = self.expr(&id.0, span)
                {
                    bind_generic(annotation(param), &actual, names, &mut bind, 0, false);
                    self.frames
                        .last_mut()
                        .unwrap()
                        .insert(Id(id.0.clone(), *pid), actual);
                }
            }
            frame = self.frames.pop().unwrap();
        }
        // Infer generic return positions of higher-order functions after the
        // ordinary arguments have supplied their input types. Initializers
        // can bind a class parameter this way even though they return unit.
        // Overloaded Python initializers often all return None, which alone
        // cannot identify a unique callback contract.
        let callback_contract = match meta {
            None => true,
            Some(m) if class.is_some() => m.signature_known && m.overloads.is_empty(),
            Some(m) => m.signature_known || overload.is_some(),
        };
        if !names.is_empty() && callback_contract {
            for (n, (label, arg)) in args.iter().enumerate() {
                let Some(actual) = arg else { continue };
                let Some(i) = slot(params, n, label.as_deref()) else {
                    continue;
                };
                let text = parameter_type(params, annotations, i);
                let Some((Some(inputs), output)) = callback_parts(text, meta.is_some()) else {
                    continue;
                };
                // An unbound class or Python parameter is unknown. Never
                // resolve a namesake while analyzing the supplied callback.
                let mut context = bind.clone();
                if meta.is_some() || class.is_some() {
                    for name in names {
                        context
                            .entry(name.clone())
                            .or_insert_with(|| self.plain("any"));
                    }
                }
                let inputs = split_top(inputs, ',')
                    .into_iter()
                    .map(|t| (None, self.annotated(&id, t, &context)))
                    .collect::<Arguments>();
                if (meta.is_some() || class.is_some())
                    && actual
                        .closure
                        .as_ref()
                        .is_some_and(|c| c.parameters.len() != inputs.len())
                {
                    continue;
                }
                if let Some(result) = self.invoke(actual, &inputs) {
                    bind_generic(output, &result, names, &mut bind, 0, meta.is_some())
                }
            }
        }
        if let Some(class) = class {
            let args = self
                .generic_names(&class)
                .iter()
                .map(|n| bind.get(n).cloned().unwrap_or_else(|| self.plain("any")))
                .collect();
            return Some(Value::new(&server.symbol(&class).name, Some(class), args));
        }
        // An enum callback can return a variant that carries no evidence
        // for one of the method's result types, e.g. and_then(|x| None).
        // Match constructor inference for the unconstrained payload.
        if meta.is_some()
            || sym
                .parent
                .is_some_and(|owner| doc.index().symbols[owner].kind == Kind::Enum)
        {
            for name in names {
                bind.entry(name.clone())
                    .or_insert_with(|| self.plain("any"));
            }
        }
        if let Some(returns) = overload
            .and_then(|o| o.returns.as_deref())
            .or(sym.ty.as_deref())
            && let Some(mut result) = self.annotated(&id, returns, &bind)
            && !names
                .iter()
                .any(|n| result.name == *n && !bind.contains_key(n))
        {
            let shape = match overload {
                Some(variant) => variant.tuple_shape.as_deref(),
                None => meta.and_then(|d| d.tuple_shape.as_deref()),
            };
            if let Some(shape) = shape
                && let Some(tuple) = self.annotated(&id, shape, &bind)
                && tuple.fixed_tuple()
                && (1..=64).contains(&tuple.args.len())
            {
                Rc::make_mut(&mut result).tuple_hint = Some(tuple);
            }
            return Some(result);
        }
        if identity.is_some() {
            return identity;
        }
        if let Some(returns) = dynamic {
            self.frames.push(frame);
            let value = self.join(&id.0, returns, true);
            self.frames.pop();
            return value;
        }
        None
    }

    /// A local spelling such as Row can denote several unrelated classes.
    /// Compare the declaring module and original class name even when the
    /// caller and the overload used two different re-exports of one class.
    fn class_key(&self, id: &Id) -> Option<(&str, &str)> {
        let doc = self.server.documents.get(&id.0)?;
        let meta = doc.foreign.get(&id.1)?;
        let symbol = self.server.symbol(id);
        if symbol.kind != Kind::Class {
            return None;
        }
        meta.qualified
            .as_deref()
            .and_then(|path| path.rsplit_once('.'))
            .or_else(|| Some((doc.index().module_name.as_deref()?, symbol.name.as_str())))
    }

    fn overload_type_matches(&self, origin: &Id, path: &str, actual: &Ty) -> bool {
        let known = actual.symbol.as_ref().and_then(|id| self.class_key(id));
        let ordinary = primitive_name(python_type_name(path)) == actual.name;
        if known.is_none() && !ordinary {
            return false;
        }
        // Resolving the parameter here only uses metadata already loaded
        // for this Python environment. It cannot schedule further imports.
        let at = self.server.symbol(origin).selection.start;
        let expected = self.named(&origin.0, path, at);
        let expected = expected.as_ref().and_then(|id| self.class_key(id));
        match (known, expected) {
            (Some(a), Some(b)) => !actual.is_class() && a == b,
            (Some(a), None) => !actual.is_class() && path.rsplit_once('.') == Some(a),
            (None, Some(_)) => false,
            (None, None) => ordinary,
        }
    }

    /// Order by receiver-independent call shape and concrete arguments.
    /// An ambiguous overload can guide the signature UI, but is never proof of
    /// a particular return type when several candidates disagree.
    fn rank(&self, id: &Id, args: &[(Option<String>, Option<Ty>)], partial: bool) -> Option<usize> {
        let metadata = self.server.documents[&id.0].foreign.get(&id.1)?;
        let mut best = None;
        let mut ambiguous = false;
        for (i, overload) in metadata.overloads.iter().enumerate() {
            let params = &overload.params;
            let mut seen = HashSet::new();
            let mut score = 0i32;
            let mut viable = true;
            for (n, (label, actual)) in args.iter().enumerate() {
                let Some(j) = slot(params, n, label.as_deref()) else {
                    viable = false;
                    break;
                };
                if matches!(
                    params[j].kind,
                    ParameterKind::VarPositional | ParameterKind::VarKeyword
                ) {
                    score -= 1;
                } else if !seen.insert(j) {
                    viable = false;
                    break;
                }
                if let Some(actual) = actual {
                    let ann = overload
                        .annotations
                        .get(j)
                        .filter(|a| !a.is_empty())
                        .map_or_else(|| annotation(&params[j]), String::as_str);
                    let weight = match_score(ann, actual, 0, &mut 256, &|path, value| {
                        self.overload_type_matches(id, path, value)
                    });
                    if weight < -8 && !partial {
                        viable = false;
                        break;
                    }
                    score += weight;
                }
            }
            if !viable {
                continue;
            }
            for (j, p) in params.iter().enumerate() {
                if !seen.contains(&j)
                    && !matches!(
                        p.kind,
                        ParameterKind::VarPositional | ParameterKind::VarKeyword
                    )
                    && !overload.optional.get(j).copied().unwrap_or(false)
                {
                    if !partial {
                        viable = false;
                        break;
                    }
                    score -= 1;
                }
            }
            if !viable {
                continue;
            }
            match best {
                Some((s, _)) if score < s => {}
                Some((s, j)) if score == s => {
                    let other: &crate::python_inspect::Overload = &metadata.overloads[j];
                    ambiguous |= other.returns != overload.returns;
                }
                _ => {
                    best = Some((score, i));
                    ambiguous = false
                }
            }
        }
        best.filter(|(score, _)| partial || (!ambiguous && *score > -8))
            .map(|(_, i)| i)
    }
}

fn slot(params: &[Parameter], n: usize, label: Option<&str>) -> Option<usize> {
    if let Some(name) = label {
        return params
            .iter()
            .position(|p| p.name == name && p.accepts_name())
            .or_else(|| {
                params
                    .iter()
                    .position(|p| p.kind == ParameterKind::VarKeyword)
            });
    }
    if let Some(param) = params.get(n)
        && matches!(
            param.kind,
            ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed
        )
    {
        return Some(n);
    }
    params
        .iter()
        .position(|p| p.kind == ParameterKind::VarPositional)
}

/// Python may spell a nullable type as Optional[T], T | None, or
/// Union[T, None]. Bind the one non-null branch without selecting among
/// multiple possible type templates. Keep nested wrapper traversal bounded.
fn generic_pattern(
    mut text: &str,
    mut depth: u8,
    python: bool,
    unit: bool,
) -> Option<(&str, Vec<&str>, u8)> {
    while depth < 12 && text.len() <= 4096 {
        text = text.trim().trim_matches(['\'', '"']);
        if python && text.contains('|') {
            let alternatives = split_top(text, '|');
            if alternatives.len() > 1 {
                if unit {
                    return None;
                }
                text = non_null(&alternatives)?;
                depth += 1;
                continue;
            }
        }
        let (path, args) = parts(text);
        if !python {
            return Some((path, args, depth));
        }
        text = match python_type_name(path) {
            "Union" | "Optional" if unit => return None,
            "Optional" | "Annotated" | "ClassVar" | "Final" | "Required" | "NotRequired"
            | "ReadOnly" => *args.first()?,
            "Union" => non_null(&args)?,
            _ => return Some((path, args, depth)),
        };
        depth += 1;
    }
    None
}

fn bind_generic(
    pattern: &str,
    actual: &Ty,
    names: &[String],
    bind: &mut Bindings,
    depth: u8,
    python: bool,
) {
    // For f<T>(x: &T), infer T from the pointee. For f<T>(x: T), an
    // explicit reference argument remains part of T, including in tuples.
    if !python && let Some(inner) = pattern.trim_start().strip_prefix('&') {
        if depth < 12 && actual.references > 0 {
            bind_generic(
                inner,
                &Value::deref_once(actual.clone()),
                names,
                bind,
                depth + 1,
                false,
            );
        }
        return;
    }
    let Some((path, args, depth)) = generic_pattern(pattern, depth, python, actual.name == "()")
    else {
        return;
    };
    let name = path.rsplit('.').next().unwrap_or(path);
    if path == name && names.iter().any(|n| n == name) {
        if let Some(previous) = bind.get_mut(name) {
            // Python permits repeated TypeVars to unify to a common
            // supertype. We lack enough evidence to choose either input.
            if python && !Value::same_type(previous, actual) {
                *previous = Value::new("any", None, vec![]);
            }
        } else if python || actual.name != "any" {
            bind.insert(name.into(), actual.clone());
        }
    } else if primitive_name(name) == "tuple" && actual.name == "tuple" {
        // A repeated variable can only bind to an unambiguous common
        // element. In the other direction every fixed slot has that type.
        if let [pattern, "..."] = args.as_slice() {
            if let Some(item) = actual.common_item() {
                bind_generic(pattern, item, names, bind, depth + 1, python);
            }
        } else if actual.arity == Arity::RepeatedTuple {
            for pattern in args {
                bind_generic(pattern, &actual.args[0], names, bind, depth + 1, python);
            }
        } else if args.len() == actual.args.len() {
            for (p, a) in args.iter().zip(&actual.args) {
                bind_generic(p, a, names, bind, depth + 1, python)
            }
        }
    } else if primitive_name(name) == actual.name || matches!(name, "Iterable" | "Iterator") {
        for (p, a) in args.iter().zip(&actual.args) {
            bind_generic(p, a, names, bind, depth + 1, python)
        }
    }
}

// Decode only literal tokens. Never execute or import annotation text.
// The Python inspector may spell its Literal arguments with either quote.
pub(crate) fn string_literal(text: &str) -> Option<String> {
    let mut tokens = u_syntax::lex_recovering(text).into_iter();
    let token = tokens.next()?;
    if token.span != (0..text.len()) {
        return None;
    }
    if let u_syntax::TokenKind::Str(value) = token.kind {
        Some(value)
    } else {
        None
    }
}

fn match_score(
    annotation: &str,
    actual: &Ty,
    depth: u8,
    fuel: &mut usize,
    matches: &impl Fn(&str, &Ty) -> bool,
) -> i32 {
    if *fuel == 0 || depth >= 6 || annotation.len() > 4096 || actual.name == "any" {
        return 0;
    }
    *fuel -= 1;
    let alternatives = split_top(annotation, '|');
    let mut best = -12;
    for ty in alternatives {
        let (path, args) = parts(ty);
        let name = primitive_name(python_type_name(path));
        let score = if name == "Literal" {
            if let Some(literal) = actual.literal.as_deref() {
                // Keep quoted strings distinct from integer and boolean
                // literals with the same spelling. Never evaluate an annotation.
                if args.iter().any(|arg| match actual.name.as_str() {
                    "str" => string_literal(arg).as_deref() == Some(literal),
                    "bool" => arg.eq_ignore_ascii_case(literal),
                    _ => *arg == literal,
                }) {
                    14
                } else {
                    -12
                }
            } else {
                0
            }
        } else if matches(path, actual) {
            // A fixed tuple has exact arity. A repeated tuple supplies its
            // one annotation at every slot, but its length is no evidence
            // for choosing between overloads of different arities.
            let repeated = name == "tuple" && matches!(args.as_slice(), [_, "..."]);
            let fixed = name == "tuple" && !repeated && !args.is_empty();
            let count = if fixed && args == ["()"] {
                0
            } else {
                args.len()
            };
            if fixed && actual.fixed_tuple() && count != actual.args.len() {
                continue;
            }
            let repeated_value = actual.arity == Arity::RepeatedTuple;
            let pairs = if repeated {
                actual.args.len()
            } else if repeated_value {
                count
            } else {
                count.min(actual.args.len())
            };
            let mut weight = 8 + i32::from(fixed && actual.fixed_tuple());
            for i in 0..pairs {
                if *fuel == 0 {
                    return 0;
                }
                let arg = args[if repeated { 0 } else { i }];
                let value = &actual.args[if repeated_value { 0 } else { i }];
                let nested = match_score(arg, value, depth + 1, fuel, matches);
                if nested < -8 {
                    weight = -12;
                    break;
                }
                if nested > 0 && (!repeated_value || weight == 8) {
                    weight += 1;
                }
            }
            weight
        } else if name == "Never" || name == "NoReturn" {
            -12
        } else if name == "SupportsIndex" && actual.name == "int" {
            5
        } else if name == "float" && actual.name == "int" {
            4
        } else if name == "Optional" || name == "Union" {
            args.iter()
                .map(|arg| match_score(arg, actual, depth + 1, fuel, matches))
                .max()
                .unwrap_or(0)
                .saturating_sub(1)
                .max(0)
        } else if matches!(name, "Annotated" | "Final") {
            args.first()
                .map_or(0, |arg| match_score(arg, actual, depth + 1, fuel, matches))
        } else if matches!(
            name,
            "int" | "float" | "str" | "bool" | "bytes" | "Array" | "Dict" | "tuple"
        ) && matches!(
            actual.name.as_str(),
            "int" | "float" | "str" | "bool" | "bytes" | "Array" | "Dict" | "tuple"
        ) {
            -12
        } else {
            0
        };
        best = best.max(score);
    }
    if annotation.is_empty() { 0 } else { best }
}

/// All completions at a dot share a single receiver query. Keep this local to
/// the editor request so a later edit or inspection cannot make it stale.
pub(crate) struct Receiver {
    pub symbol: Id,
    pub class: bool,
    // Member lookup dereferences Self. A free function gets the original
    // value, including an explicit reference.
    reference: bool,
    pub projected: Option<(String, Vec<Parameter>)>,
    bindings: Bindings,
}

impl Receiver {
    pub(crate) fn bound_type(&self, name: &str) -> bool {
        self.bindings.contains_key(name)
    }
}

impl Server {
    /// U enum methods and U-defined Python methods declare an explicit first
    /// parameter. An instance supplies that input, a namespace does not.
    pub fn supplies_parameter(&self, owner: &Id, method: &Id) -> bool {
        let enum_type = self.symbol(owner);
        if enum_type.kind != Kind::Enum {
            return self.binds_receiver(owner, method);
        }
        let symbol = self.symbol(method);
        owner.0 == method.0
            && symbol.kind == Kind::Method
            && symbol.parent == Some(owner.1)
            && symbol.params.first().is_some_and(|p| {
                matches!(
                    p.kind,
                    ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed
                ) && annotation(p).split('<').next() == Some(enum_type.name.as_str())
            })
    }

    pub fn visible_member(&self, owner: &Id, namespace: bool, member: &Id) -> bool {
        namespace || self.symbol(owner).kind != Kind::Enum || self.supplies_parameter(owner, member)
    }

    /// Operators navigate to a declared method when available.
    /// Each token has its own operands, including the shared middle of a chain.
    pub fn operator_target(&self, uri: &str, offset: usize) -> Option<(usize, Id)> {
        let index = self.documents.get(uri)?.index();
        let token = index.first(offset);
        if !index.tokens.get(token)?.span.contains(&offset) {
            return None;
        }
        let token = token
            .checked_sub(1)
            .filter(|i| index.shifts.contains(i))
            .unwrap_or(token);
        let operation = index.operators.get(&token)?;
        let mut query = Query::new(self);
        let implements = |recv: &Id, interface| {
            self.ancestors(recv)
                .iter()
                .any(|id| self.symbol(id).name == interface)
        };
        let (op, left, right) = match operation {
            Operation::Unary(op, arg) => {
                let (interface, name) = match op {
                    UnaryOp::Neg => ("Neg", "neg"),
                    UnaryOp::Invert => ("Invert", "invert"),
                    UnaryOp::Not => ("Not", "not"),
                    UnaryOp::Ref | UnaryOp::Deref => return None,
                };
                let value = query.expr(uri, arg)?;
                let recv = value.symbol.as_ref()?;
                if recv.0.starts_with("python://") && *op != UnaryOp::Not {
                    return Some((token, self.member(recv, &format!("__{name}__"))?));
                }
                if !implements(recv, interface) {
                    return None;
                }
                return Some((token, self.member(recv, name)?));
            }
            Operation::Infix(op, left, right) => (op, left, right),
        };
        let left = query.expr(uri, left);
        let right = query.expr(uri, right);
        let python = |id: &&Id| id.0.starts_with("python://");
        let ComparisonOp::Binary(op) = op else {
            let value = right?;
            let receiver = value.symbol.as_ref()?;
            let name = if receiver.0.starts_with("python://") {
                "__contains__"
            } else if receiver.0.starts_with("u://stdlib/core/") {
                match value.name.as_str() {
                    "Array" | "str" => "contains",
                    "Dict" => "containsKey",
                    _ => return None,
                }
            } else {
                return None;
            };
            return Some((token, self.member(receiver, name)?));
        };
        // Native sequence repetition has no int.mul declaration.
        if *op == BinaryOp::Mul
            && left
                .as_ref()
                .is_some_and(|a| a.sequence_operator(*op, right.as_ref()))
        {
            return None;
        }
        let left = left.as_ref().and_then(|v| v.symbol.as_ref());
        let right = right.as_ref().and_then(|v| v.symbol.as_ref());
        let (forward, reflected, interface) = Query::operator_names(*op);
        let mut host = false;
        for (receiver, name) in [(left, forward), (right, reflected)] {
            if let Some(receiver) = receiver.filter(python) {
                host = true;
                if let Some(method) = self.member(receiver, &format!("__{name}__")) {
                    return Some((token, method));
                }
            }
        }
        let (mut receiver, right) = (left?, right?);
        if host {
            return None;
        }
        if receiver.0 == "u://stdlib/core/primitives.u"
            && receiver.0 == right.0
            && self.symbol(receiver).name == "int"
            && self.symbol(right).name == "float"
        {
            receiver = right;
        }
        if !implements(receiver, interface) {
            return None;
        }
        Some((token, self.member(receiver, Query::u_method(*op))?))
    }

    pub fn member_context(&self, uri: &str, dot: usize) -> Option<Receiver> {
        let mut query = Query::new(self);
        let ty = query.receiver(uri, dot)?;
        let index = self.documents[uri].index();
        let symbol = ty.symbol.clone().or_else(|| {
            (ty.name == "tuple")
                .then(|| self.builtin_type("Iterable"))
                .flatten()
        })?;
        let mut bindings = if ty.is_class()
            && index.double_colon(dot)
            && let Some(method) = self.member(&symbol, index.token(dot + 1))
        {
            query.signature_bindings(uri, dot + 1, &ty, &method)
        } else {
            query.bindings(&ty)
        };
        if ty.name == "tuple"
            && let Some(item) = query.element(&ty, None)
        {
            bindings.insert("T".into(), item);
        }
        Some(Receiver {
            symbol,
            class: ty.is_class(),
            reference: ty.references != 0,
            projected: None,
            bindings,
        })
    }

    /// An instance invoked directly, or a bound method stored in a
    /// variable, has an implicit receiver even without a dot at the call.
    pub fn call_receiver(&self, uri: &str, token: usize, method: &Id) -> Option<Receiver> {
        let kind = self.symbol(method).kind;
        if !matches!(
            kind,
            Kind::Method | Kind::Function | Kind::Variable | Kind::Constant
        ) {
            return None;
        }
        if kind != Kind::Method
            && self
                .documents
                .get(&method.0)?
                .index()
                .flow
                .python_classes
                .is_empty()
        {
            // Skip ordinary direct calls. A local adapter can shadow a
            // function of the same name, so compare the actual binding.
            let index = self.documents.get(uri)?.index();
            let called = index.tokens.get(token)?;
            if method.0.starts_with("u://")
                || method.0.starts_with("python://")
                || method.0 == uri
                    && called.kind == TokenKind::Ident
                    && index.local(&called.text, called.span.start) == Some(method.1)
            {
                return None;
            }
        }
        let mut query = Query::new(self);
        let target = query.end(uri, token)?;
        if let Some(adapter) = &target.adapter {
            let recv = target.receiver.as_ref();
            return Some(Receiver {
                symbol: recv
                    .and_then(|ty| ty.symbol.clone())
                    .unwrap_or_else(|| method.clone()),
                class: false,
                reference: recv.is_some_and(|ty| ty.references != 0),
                projected: Some((target.name.clone(), adapter.params.clone())),
                bindings: recv.map(|ty| query.bindings(ty)).unwrap_or_default(),
            });
        }
        let recv = target.receiver.as_ref().unwrap_or(&target);
        let symbol = recv.symbol.as_ref()?;
        let bound = target.receiver.is_some() && target.callable.as_ref() == Some(method);
        (bound || self.binds_receiver(symbol, method)).then(|| Receiver {
            symbol: symbol.clone(),
            class: recv.is_class(),
            reference: recv.references != 0,
            projected: None,
            bindings: query.signature_bindings(uri, token, recv, method),
        })
    }

    pub fn type_of(&self, id: &Id) -> Option<Id> {
        let id = self.target(id.clone());
        let sym = self.symbol(&id);
        if sym.kind.is_type() || sym.kind == Kind::Module {
            return Some(id);
        }
        if sym.kind == Kind::EnumMember {
            return Some(Id(id.0, sym.parent?));
        }
        let mut q = Query::new(self);
        let value = q.value(id, sym.selection.start, None)?;
        if let Some(ty) = &value.symbol {
            return Some(ty.clone());
        }
        q.invoke(&value, &[])?.symbol.clone()
    }

    pub fn type_at(&self, uri: &str, token: usize) -> Option<Id> {
        if self
            .documents
            .get(uri)?
            .index()
            .type_tokens
            .contains(&token)
            && let Some(id) = self.resolve(uri, token)
            && self.symbol(&id).kind.is_type()
        {
            return Some(id);
        }
        let mut q = Query::new(self);
        let value = q.end(uri, token)?;
        if let Some(ty) = &value.symbol {
            return Some(ty.clone());
        }
        let args = q.call_args(uri, token);
        q.invoke_known(&value, args.as_deref())?.symbol.clone()
    }

    pub fn callable(&self, id: &Id) -> Option<Id> {
        let mut q = Query::new(self);
        let value = q.value(id.clone(), self.symbol(id).selection.start, None)?;
        q.callable_id(&value)
    }

    pub fn callable_at(&self, uri: &str, token: usize) -> Option<Id> {
        let mut q = Query::new(self);
        let value = q.end(uri, token)?;
        q.callable_id(&value)
    }

    /// A selected function can have a contract without a unique declaration.
    /// Anonymous annotations keep just their positional slots.
    pub fn callback_signature(&self, uri: &str, token: usize) -> Option<(String, Vec<Parameter>)> {
        let value = Query::new(self).end(uri, token)?;
        if value.references != 0
            || value.name != "fn"
            || value.args.is_empty()
            || value.callable.is_some()
        {
            return None;
        }
        if let Some(stored) = &value.stored {
            return Some((stored.label.clone(), stored.params.clone()));
        }
        let Some(inputs) = value.callback_inputs() else {
            return Some((value.label(), vec![]));
        };
        let inputs = inputs.get(usize::from(value.chained.is_some())..)?;
        let mut params = Vec::with_capacity(inputs.len());
        let mut size = 0;
        let mut budget = LABEL_BUDGET;
        for input in inputs {
            let label = input.label_with_budget(&mut budget);
            size += label.len();
            if size > 4096 {
                return None;
            }
            params.push(label);
        }
        let result = value.args.last()?.label_with_budget(&mut budget);
        let label = format!("fn({}) -> {result}", params.join(", "));
        let params = params
            .into_iter()
            .map(|label| Parameter {
                name: String::new(),
                label,
                kind: ParameterKind::PositionalOnly,
            })
            .collect();
        Some((label, params))
    }

    pub fn class_receiver(&self, uri: &str, dot: usize) -> bool {
        Query::new(self)
            .receiver(uri, dot)
            .is_some_and(|ty| ty.is_class())
    }

    pub fn receiver(&self, uri: &str, dot: usize) -> Option<Id> {
        Query::new(self).receiver(uri, dot)?.symbol.clone()
    }

    pub(super) fn matched_variant(&self, uri: &str, tag: usize) -> Option<Id> {
        let index = self.documents[uri].index();
        let matched = index.flow.pattern_tags.get(&tag)?;
        let mut query = Query::new(self);
        let owner = query.expr(uri, matched)?;
        query.pattern_variant(uri, tag, &owner)
    }

    pub fn receiver_member(&self, uri: &str, dot: usize, name: &str) -> Option<Id> {
        let mut query = Query::new(self);
        let receiver = query.receiver(uri, dot)?;
        query
            .selected_member(&receiver, name)
            .or_else(|| query.chain_function(uri, dot + 1, &receiver))
    }

    /// Assignment diagnostics need stronger evidence than completion. Trace a
    /// short chain of stable local aliases to an actual imported constructor.
    /// A factory's return annotation, a conditional or an arbitrary value
    /// inferred from a docstring cannot establish the receiver's identity.
    pub(crate) fn inspected_instance(&self, uri: &str, receiver: &Span) -> Option<Id> {
        let index = self.documents.get(uri)?.index();
        let identifier = |span: &Span| {
            let token = index.tokens.get(index.first(span.start))?;
            (token.kind == TokenKind::Ident && token.span == *span).then_some(token.text.as_str())
        };
        let mut span = receiver;
        for _ in 0..12 {
            if let Some(Step::Call(callee, _)) = index.flow.steps.get(span) {
                let mut head = callee;
                let mut members = vec![];
                while let Some(Step::Member(base, name, false)) = index.flow.steps.get(head) {
                    if members.len() >= 32 {
                        return None;
                    }
                    members.push(name.as_str());
                    head = base;
                }
                let name = identifier(head)?;
                let root = index.local(name, head.start)?;
                if index.flow.writes.contains_key(&root) {
                    return None;
                }
                let path = std::iter::once(name).chain(members.into_iter().rev());
                let id = Query::new(self).imported_path(uri, head.start, path)?;
                let class = self.documents.get(&id.0)?.foreign.get(&id.1)?;
                return (self.symbol(&id).kind == Kind::Class && class.overloads.is_empty())
                    .then_some(id);
            }
            let local = index.local(identifier(span)?, span.start)?;
            let binding = &index.symbols[local];
            if !matches!(binding.kind, Kind::Constant | Kind::Variable)
                || binding.ty.is_some()
                || index.flow.writes.contains_key(&local)
            {
                return None;
            }
            span = binding.initializer.as_ref()?;
        }
        None
    }

    pub fn expression_type_label(&self, uri: &str, token: usize) -> Option<String> {
        let ty = Query::new(self).end(uri, token)?;
        self.render_value_label(ty)
    }

    pub fn type_label_at(&self, id: &Id, offset: usize) -> Option<String> {
        let ty = Query::new(self).value(id.clone(), offset, None)?;
        self.render_value_label(ty)
    }

    fn render_value_label(&self, ty: Ty) -> Option<String> {
        if ty
            .symbol
            .as_ref()
            .is_some_and(|id| self.symbol(id).kind == Kind::Module)
            || ty.references == 0
                && matches!(ty.name.as_str(), "any" | "never" | "fn")
                && ty.args.is_empty()
        {
            return None;
        }
        let label = ty.label();
        // Foreign method labels come from inspection or sidecar metadata.
        if let (Some(method), Some(recv)) = (&ty.callable, &ty.receiver)
            && self.symbol(method).kind == Kind::Method
            && let Some(symbol) = &recv.symbol
            && (recv.is_class() || !recv.args.is_empty())
            && (method.0.starts_with("python://") || self.documents[&method.0].index().is_interface)
        {
            let receiver = Receiver {
                symbol: symbol.clone(),
                class: recv.is_class(),
                reference: recv.references != 0,
                projected: None,
                bindings: Query::new(self).bindings(recv),
            };
            return Some(self.specialize(&receiver, method, &label));
        }
        Some(label)
    }

    pub fn overload_at(&self, uri: &str, callee: usize, id: &Id) -> Option<usize> {
        let def = self.documents.get(&id.0)?.foreign.get(&id.1)?;
        if def.overloads.is_empty() {
            return None;
        }
        let mut q = Query::new(self);
        let args = q.call_args(uri, callee)?;
        let skip = usize::from(
            def.instance_method
                && self.documents[uri].index().is_member(callee)
                && self.class_receiver(uri, callee - 1),
        );
        q.rank(id, args.get(skip..).unwrap_or_default(), true)
    }

    /// Only whole type words are specialized. Parameter names, identifiers
    /// containing a type parameter and string defaults are left untouched.
    pub fn specialize(&self, receiver: &Receiver, id: &Id, label: &str) -> String {
        let substitutions = &receiver.bindings;
        if !substitutions.keys().any(|name| label.contains(name)) {
            return label.into();
        }
        // A bound ordering method can omit key only for directly comparable
        // elements. The checker represents mixed numeric arrays with a union.
        // Specialize before substitution so defaults in nested types survive.
        let required;
        let label = if id.0 == "u://stdlib/core/array.u"
            && let Some(key) = self.symbol(id).params.first()
            && key.kind == ParameterKind::KeywordOnly
            && key.name == "key"
            && let Some(item) = substitutions.get("T")
            && (item.references > 0
                || !matches!(item.name.as_str(), "any" | "never" | "bool" | "str")
                    && !item
                        .name
                        .split(" | ")
                        .all(|ty| matches!(ty, "int" | "float")))
        {
            required = label.replacen(&key.label, key.label.trim_end_matches(" = ..."), 1);
            required.as_str()
        } else {
            label
        };
        // Explicit U method type parameters shadow class parameters. Python
        // methods can instead refer to the class TypeVar in their annotations.
        let shadowed = self
            .symbol(id)
            .owner
            .is_some()
            .then(|| self.documents[&id.0].index().flow.generics.get(&id.1))
            .flatten();
        let mut result = String::with_capacity(label.len());
        let mut budget = LABEL_BUDGET;
        let mut i = 0;
        let mut depth = 0usize;
        let mut default_depth = None;
        let chars = label.as_bytes();
        while i < label.len() {
            let start = i;
            let next = chars[i];
            if matches!(next, b'\'' | b'"') {
                i += 1;
                while i < chars.len() {
                    let c = chars[i];
                    i += 1;
                    if c == next {
                        break;
                    }
                    if c == b'\\' && i < chars.len() {
                        i += 1;
                    }
                }
                result.push_str(&label[start..i]);
            } else if next.is_ascii_alphanumeric() || next == b'_' || !next.is_ascii() {
                while i < chars.len()
                    && (chars[i].is_ascii_alphanumeric()
                        || chars[i] == b'_'
                        || !chars[i].is_ascii())
                {
                    i += 1
                }
                let word = &label[start..i];
                if default_depth.is_none()
                    && let Some(value) = substitutions.get(word)
                    && !shadowed.is_some_and(|names| names.iter().any(|name| name == word))
                    && !label[i..].trim_start().starts_with(':')
                    && (!label[i..].trim_start().starts_with('=')
                        || label[..start].trim_end().ends_with(':'))
                    && !(word != "Self" && label[..start].ends_with('.'))
                {
                    if value.references != 0 && result.ends_with('&') {
                        result.push(' ');
                    }
                    result.push_str(&value.label_with_budget(&mut budget));
                } else {
                    result.push_str(word);
                }
            } else {
                match next {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => {
                        depth = depth.saturating_sub(1);
                        if default_depth.is_some_and(|d| depth < d) {
                            default_depth = None
                        }
                    }
                    b'=' if default_depth.is_none() => default_depth = Some(depth),
                    b',' if default_depth == Some(depth) => default_depth = None,
                    _ => (),
                }
                result.push(next as char);
                i += 1;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inferred_references_share_the_type_label_budget() {
        let item = Value::reference(Value::new("int", None, vec![]));
        let nested = Value::reference(item.clone());
        assert_eq!(nested.label(), "& &int");
        let mut budget = 4;
        assert_eq!(nested.label_with_budget(&mut budget), "& &int");
        assert_eq!(item.label_with_budget(&mut budget), "&…");
        assert_eq!(budget, 0);
        let mut shared = item;
        for _ in 0..20 {
            shared = Value::tuple(vec![shared.clone(), shared], false);
        }
        let label = shared.label();
        assert!(label.contains('…') && label.matches('&').count() < LABEL_BUDGET);
    }

    #[test]
    fn annotations_retain_nested_function_boundaries_and_quoted_literals() {
        assert_eq!(
            function_parts("fn(fn(A) -> B, (B, C)) -> fn(B) -> C"),
            Some(("fn(A) -> B, (B, C)", "fn(B) -> C"))
        );
        assert_eq!(
            parts("Map<fn(fn(A) -> B, C) -> D, E>"),
            ("Map", vec!["fn(fn(A) -> B, C) -> D", "E"])
        );
        assert_eq!(
            split_top("Literal['a,b', 'z'] | None", '|'),
            vec!["Literal['a,b', 'z']", "None"]
        );
        assert_eq!(
            parts("Literal['a,b', 'c']"),
            ("Literal", vec!["'a,b'", "'c'"])
        );
    }
}
