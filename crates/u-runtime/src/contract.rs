//! Shared core contracts and runtime checks when dynamic values cross a
//! typed binding, argument, result or collection boundary.
use super::*;

#[cfg(test)]
mod arrays;
#[cfg(test)]
mod dictionaries;
use foreign::{ContainerKind, SnapshotError};
use std::{io::Write, rc::Weak, sync::LazyLock};

fn intrinsic_print(args: CallArgs, session: &Session, s: &Source, span: &Span) -> Outcome<Value> {
    let (mut sep, mut end, mut flush) = (None, None, false);
    for (name, value) in args.named {
        let ty = match name.as_str() {
            "sep" | "end" => Type::Str,
            "flush" => Type::Bool,
            _ => return Err(s.error(span, format!("unknown named argument `{name}` for print"))),
        };
        let value = session
            .coerce(&ty, value)
            .map_err(|e| s.error(span, format!("print `{name}`: {e}")))?;
        match (name.as_str(), value) {
            ("sep", Value::Str(text)) => sep = Some(text),
            ("end", Value::Str(text)) => end = Some(text),
            ("flush", Value::Bool(flag)) => flush = flag,
            _ => unreachable!("coerced print option"),
        }
    }

    // Validate all options before rendering. A foreign display hook may
    // re-enter U, so never hold the stdout lock while formatting a value.
    let values = args
        .positional
        .into_iter()
        .map(|value| match value {
            Value::Str(text) => text,
            _ => value.to_string(),
        })
        .collect::<Vec<_>>();
    let end = end.as_deref().unwrap_or("\n");
    let result = write_print(&values, sep.as_deref().unwrap_or(" "), end, flush);
    session
        .stdout_pending
        .set(result.is_ok() && !flush && !end.ends_with('\n'));
    result.map_err(|e| s.failure(span, format!("printing failed: {e}"), Some(e.kind())))?;
    Ok(Value::Unit)
}

// Write the separator as needed. A long separator repeated across an
// expansion must not require allocating the entire combined line.
fn write_print(values: &[String], sep: &str, end: &str, flush: bool) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    for (i, text) in values.iter().enumerate() {
        if i > 0 {
            out.write_all(sep.as_bytes())?;
        }
        out.write_all(text.as_bytes())?;
    }
    out.write_all(end.as_bytes())?;
    if flush {
        out.flush()?;
    }
    Ok(())
}

fn intrinsic_len(values: Vec<Value>) -> Result<Value, String> {
    let [value] = values.as_slice() else {
        return Err("len expects 1 argument".into());
    };
    let length = match value {
        Value::View(view) => {
            view.check()?;
            view.len()
        }
        Value::Array(a) => a.borrow().len(),
        Value::Dict(d) => d.borrow().len(),
        Value::Str(s) => s.chars().count(),
        Value::Tuple(t) => t.len(),
        Value::Foreign(f) => f.length()?,
        _ => return Err("value does not have a length".into()),
    };
    i64::try_from(length)
        .map(Value::Int)
        .map_err(|_| "length exceeds int range".into())
}
fn intrinsic_assert(values: Vec<Value>) -> Result<Value, String> {
    let (value, message) = match values.as_slice() {
        [value] => (value, "assertion failed"),
        [value, Value::Str(message)] => (value, message.as_str()),
        _ => return Err("assert expects a boolean and an optional message".into()),
    };
    if !matches!(value, Value::Bool(_) | Value::Foreign(_)) {
        return Err("assert expects a boolean and an optional message".into());
    }
    value
        .truthy()?
        .then_some(Value::Unit)
        .ok_or_else(|| message.to_owned())
}
fn intrinsic_range(args: CallArgs) -> Result<Value, String> {
    let mut slots = [None; 3];
    if args.positional.len() > 3 {
        return Err("range expects one to three int arguments".into());
    }
    // range(end) is the only positional shorthand. Supplying end by
    // name instead binds a single positional argument to start.
    let short = args.positional.len() == 1 && !args.named.contains_key("end");
    if short && args.named.contains_key("start") {
        return Err("duplicate argument `start`".into());
    }
    let mut put = |slot: usize, value: Value| {
        let n = value.integer_index("range expects int arguments")?;
        if slots[slot].replace(n).is_some() {
            return Err(format!(
                "duplicate argument `{}`",
                ["start", "end", "step"][slot]
            ));
        }
        Ok(())
    };
    for (i, value) in args.positional.into_iter().enumerate() {
        put(i + usize::from(short), value)?;
    }
    for (name, value) in args.named {
        let slot = match name.as_str() {
            "start" => 0,
            "end" => 1,
            "step" => 2,
            _ => return Err(format!("unknown named argument `{name}`")),
        };
        put(slot, value)?;
    }
    let start = slots[0].unwrap_or(0);
    let end = slots[1].ok_or("range requires an end argument")?;
    let step = slots[2].unwrap_or(1);
    let cursor = match step {
        0 => return Err("range step cannot be zero".into()),
        1 => NativeIterator::Range(start..end),
        _ => NativeIterator::Stepped {
            next: start,
            end,
            step,
        },
    };
    Ok(Value::Iterator(Rc::new(RefCell::new(cursor))))
}

impl Builtin {
    pub(super) fn invoke(
        self,
        args: CallArgs,
        session: &Session,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let result = match self {
            Self::Int | Self::Float | Self::Bool | Self::Str | Self::Abs => {
                convert::convert(self, args)
            }
            Self::Range => intrinsic_range(args),
            Self::Next
            | Self::Collect
            | Self::Sorted
            | Self::Sum
            | Self::Min
            | Self::Max
            | Self::Any
            | Self::All => Err("iterator consumer requires an interpreter".into()),
            Self::Iter
            | Self::Map
            | Self::Filter
            | Self::Zip
            | Self::Enumerate
            | Self::Batched
            | Self::Reversed => Err("iterator adapter requires an interpreter".into()),
            Self::Len => args.require_positional().and_then(intrinsic_len),
            Self::Assert => args.require_positional().and_then(intrinsic_assert),
            Self::Print => return intrinsic_print(args, session, s, span),
        };
        s.at(span, result)
    }
}

pub(super) fn intrinsic(link: &str) -> Result<Value, String> {
    Ok(Value::Builtin(match link {
        "print" => Builtin::Print,
        "convert.int" => Builtin::Int,
        "convert.float" => Builtin::Float,
        "convert.bool" => Builtin::Bool,
        "convert.str" => Builtin::Str,
        "abs" => Builtin::Abs,
        "len" => Builtin::Len,
        "assert" => Builtin::Assert,
        "range" => Builtin::Range,
        "iter" => Builtin::Iter,
        "next" => Builtin::Next,
        "map" => Builtin::Map,
        "filter" => Builtin::Filter,
        "zip" => Builtin::Zip,
        "enumerate" => Builtin::Enumerate,
        "batched" => Builtin::Batched,
        "collect" => Builtin::Collect,
        "sorted" => Builtin::Sorted,
        "reversed" => Builtin::Reversed,
        "sum" => Builtin::Sum,
        "min" => Builtin::Min,
        "max" => Builtin::Max,
        "any_of" => Builtin::Any,
        "all_of" => Builtin::All,
        _ => return Err(format!("unknown @lang intrinsic `{link}`")),
    }))
}

pub(super) struct NativeMethod {
    pub name: &'static str,
    pub params: &'static [Param],
    pub result: &'static str,
}

struct Contracts {
    methods: HashMap<&'static str, HashMap<&'static str, NativeMethod>>,
    operators: HashMap<&'static str, HashSet<(&'static str, &'static str)>>,
}
static CONTRACTS: LazyLock<Contracts> = LazyLock::new(|| {
    let mut contracts = Contracts {
        methods: HashMap::new(),
        operators: HashMap::new(),
    };
    for (_, program) in u_syntax::core_programs() {
        for stmt in &program.items {
            u_syntax::validate_lang_link(stmt, None).expect("invalid bundled @lang declaration");
            match stmt {
                Stmt::Class {
                    name: owner,
                    lang: Some(_),
                    body,
                    ..
                } => {
                    for method in body {
                        if let Stmt::Def {
                            name,
                            params,
                            return_type,
                            lang: Some(_),
                            ..
                        } = method
                        {
                            contracts.methods.entry(owner).or_default().insert(
                                name,
                                NativeMethod {
                                    name,
                                    params,
                                    result: return_type,
                                },
                            );
                        }
                    }
                }
                Stmt::Impl {
                    target,
                    interface,
                    body,
                    ..
                } => {
                    for method in body {
                        u_syntax::validate_lang_link(method, Some(target))
                            .expect("invalid bundled operator");
                        if let Stmt::Def { name, .. } = method {
                            contracts
                                .operators
                                .entry(target)
                                .or_default()
                                .insert((interface, name));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    contracts
});

pub(super) fn native_owner(value: &Value) -> Option<&'static str> {
    Some(match value {
        Value::Array(_) | Value::View(_) => "Array",
        Value::Dict(_) => "Dict",
        Value::Int(_) => "int",
        Value::Float(_) => "float",
        Value::Bool(_) => "bool",
        Value::Str(_) => "str",
        _ => return None,
    })
}

pub(super) fn native_method(owner: &str, name: &str) -> Option<&'static NativeMethod> {
    let names = CONTRACTS.methods.get(owner)?;
    names.get(name).or_else(|| {
        let canonical = u_syntax::contracts::canonical_name(owner, name);
        (canonical != name).then(|| names.get(canonical)).flatten()
    })
}

pub(super) fn method(value: &Value, name: &str) -> Option<&'static [Param]> {
    if name == "iter" && matches!(value, Value::Tuple(_) | Value::Iterator(_)) {
        return Some(&[]);
    }
    Some(native_method(native_owner(value)?, name)?.params)
}
pub(super) fn operator(primitive: &str, interface: &str, name: &str) -> Result<(), String> {
    if CONTRACTS
        .operators
        .get(primitive)
        .is_some_and(|set| set.contains(&(interface, name)))
    {
        Ok(())
    } else {
        Err(format!(
            "missing `{interface}.{name}` implementation for `{primitive}`"
        ))
    }
}

pub(super) fn annotation(text: &str, generics: &[String]) -> Type {
    let ty = u_types::parse_type(text);
    if generics.is_empty() {
        ty
    } else {
        substitute(ty, &|name| {
            generics
                .iter()
                .find(|n| n.as_str() == name)
                .cloned()
                .map(Type::Generic)
        })
    }
}

pub(super) fn substitute(ty: Type, lookup: &impl Fn(&str) -> Option<Type>) -> Type {
    let nested = |ty: Box<Type>| Box::new(substitute(*ty, lookup));
    let list = |types: Vec<Type>| types.into_iter().map(|ty| substitute(ty, lookup)).collect();
    match ty {
        Type::Named(ref name) | Type::Generic(ref name) => lookup(name).unwrap_or(ty),
        Type::Applied(name, types) => Type::Applied(name, list(types)),
        Type::Array(t) => Type::Array(nested(t)),
        Type::Dict(k, v) => Type::Dict(nested(k), nested(v)),
        Type::Iterator(t) => Type::Iterator(nested(t)),
        Type::Tuple(types) => Type::Tuple(list(types)),
        Type::Ref(t) => Type::Ref(nested(t)),
        Type::Union(types) => Type::Union(list(types)),
        Type::Function { params, result } => Type::Function {
            params: params
                .into_iter()
                .map(|(n, t)| (n, substitute(t, lookup)))
                .collect(),
            result: nested(result),
        },
        _ => ty,
    }
}

// Metadata follows a typed storage allocation, including after a receiver
// is rebound. A weak pointer prevents reuse of a stale allocation address.
type TypedAlloc<T> = RefCell<HashMap<usize, (Weak<RefCell<T>>, Hint)>>;
#[derive(Default)]
pub(super) struct Storage {
    arrays: TypedAlloc<Vec<Value>>,
    dicts: TypedAlloc<IndexMap<Key, Value>>,
}
impl Storage {
    // Explicit collection copies have the same element contracts as their
    // source. Preserve these checks on the fresh allocation without running
    // conversions that could detach an intentionally shared child.
    pub(super) fn inherit(&self, source: &Value, copy: &Value) {
        fn transfer<T>(table: &TypedAlloc<T>, source: &Rc<RefCell<T>>, copy: &Rc<RefCell<T>>) {
            if let Some(hint) = lookup(table, source) {
                remember(table, copy, hint);
            }
        }
        match (source, copy) {
            (Value::Array(from), Value::Array(to)) => transfer(&self.arrays, from, to),
            (Value::View(view), Value::Array(to)) => self.inherit_view(&view.source, to),
            (Value::Dict(from), Value::Dict(to)) => transfer(&self.dicts, from, to),
            _ => unreachable!("matching collection storage"),
        }
    }

    // Project the live owner's contract, never a separate contract that can
    // drift from the one enforced by writes through the original collection.
    fn view_hint(&self, source: &ViewSource) -> Option<Hint> {
        match source {
            ViewSource::Array(a) => lookup(&self.arrays, a),
            ViewSource::Values(d) | ViewSource::Items(d) => {
                let Hint {
                    ty: Type::Dict(k, v),
                    names,
                } = lookup(&self.dicts, d)?
                else {
                    return None;
                };
                let item = match source {
                    ViewSource::Items(_) => Box::new(Type::Tuple(vec![*k, *v])),
                    _ => v,
                };
                Some(Hint {
                    ty: Type::Array(item),
                    names,
                })
            }
        }
    }

    pub(super) fn inherit_view(&self, source: &ViewSource, copy: &Array) {
        if let Some(hint) = self.view_hint(source) {
            remember(&self.arrays, copy, hint);
        }
    }

    /// Borrow a live storage contract for a callback-free run of rows.
    /// Unregistered dictionaries may still acquire a receiver contract.
    pub(super) fn dict_type(&self, dict: &Dict) -> Option<std::cell::Ref<'_, Type>> {
        std::cell::Ref::filter_map(self.dicts.borrow(), |table| {
            table
                .get(&(Rc::as_ptr(dict) as usize))
                .map(|(_, hint)| &hint.ty)
        })
        .ok()
    }

    /// Only the contract on this allocation can prove that a length query
    /// cannot encounter nested values. An expression type alone may describe
    /// an unchecked host result or have been replaced since the last call.
    pub(super) fn flat_collection(&self, value: &Value) -> bool {
        fn flat<T>(table: &TypedAlloc<T>, value: &Rc<RefCell<T>>) -> bool {
            let table = table.borrow();
            let Some((_, hint)) = table.get(&(Rc::as_ptr(value) as usize)) else {
                return false;
            };
            matches!(&hint.ty, Type::Array(item) | Type::Dict(_, item)
                if matches!(item.as_ref(), Type::Int | Type::Float | Type::Bool | Type::Str | Type::Unit))
        }
        match value {
            Value::Array(a) => flat(&self.arrays, a),
            Value::Dict(d) => flat(&self.dicts, d),
            _ => false,
        }
    }

    pub(super) fn untyped_collection(&self, value: &Value) -> bool {
        fn registered<T>(table: &TypedAlloc<T>, value: &Rc<RefCell<T>>) -> bool {
            table.borrow().contains_key(&(Rc::as_ptr(value) as usize))
        }
        match value {
            Value::Array(a) => !registered(&self.arrays, a),
            Value::View(v) => self.view_hint(&v.source).is_none(),
            Value::Dict(d) => !registered(&self.dicts, d),
            _ => false,
        }
    }
}

fn remember<T>(table: &TypedAlloc<T>, a: &Rc<RefCell<T>>, ty: Hint) {
    let mut table = table.borrow_mut();
    if table.len() > 128 && table.len().is_multiple_of(64) {
        table.retain(|_, (weak, _)| weak.strong_count() > 0);
    }
    table.insert(Rc::as_ptr(a) as usize, (Rc::downgrade(a), ty));
}
fn lookup<T>(table: &TypedAlloc<T>, a: &Rc<RefCell<T>>) -> Option<Hint> {
    table
        .borrow()
        .get(&(Rc::as_ptr(a) as usize))
        .map(|(_, ty)| ty.clone())
}

// Exact native scalars and dynamic contracts transfer the value intact.
// This test does not call host hooks or inspect mutable storage.
#[inline]
pub(super) fn unchanged(ty: &Type, value: &Value) -> bool {
    matches!(
        (ty, value),
        (Type::Any | Type::Generic(_), _)
            | (Type::Int, Value::Int(_))
            | (Type::Float, Value::Float(_))
            | (Type::Bool, Value::Bool(_))
            | (Type::Str, Value::Str(_))
            | (Type::Unit, Value::Unit)
    )
}

impl FunctionContract {
    fn equivalent(&self, names: &Names, params: &[(String, Type)], result: &Type) -> bool {
        self.params.len() == params.len()
            && self
                .params
                .iter()
                .zip(params)
                .all(|((label, ty), (next, arg))| {
                    label == next && self.names.same_type(ty, names, arg)
                })
            && self.names.same_type(&self.result, names, result)
    }

    // A later positional projection of the same arity already enforces
    // everything this particular layer would check.
    fn transparent(&self) -> bool {
        self.result == Type::Any && self.params.iter().all(|(_, ty)| *ty == Type::Any)
    }
}

impl CheckedFunction {
    fn project(value: Value, names: &Names, params: &[(String, Type)], result: &Type) -> Value {
        let (inner, prior) = match value {
            Value::CheckedFunction(previous) => {
                let same = previous.contract.equivalent(names, params, result);
                if same && previous.contract.params == params && previous.contract.result == *result
                {
                    return Value::CheckedFunction(previous);
                }
                let Self {
                    inner,
                    mut prior,
                    contract,
                } = Rc::unwrap_or_clone(previous);
                if !same && !contract.transparent() {
                    prior.push(contract);
                } else if prior
                    .last()
                    .is_some_and(|layer| layer.equivalent(names, params, result))
                {
                    // A dynamic projection may have separated two equal ones.
                    prior.pop();
                }
                (inner, prior)
            }
            inner => (inner, Vec::new()),
        };
        Value::CheckedFunction(Rc::new(Self {
            inner,
            prior,
            contract: Rc::new(FunctionContract {
                names: names.clone(),
                params: params.to_vec(),
                result: result.clone(),
            }),
        }))
    }
}

fn variant_fields<'a>(
    owner: &'a EnumType,
    tag: &str,
    args: &[Type],
    field_count: usize,
) -> Option<Vec<&'a Type>> {
    if owner.type_params.len() != args.len() {
        return None;
    }
    let (variant, _) = owner.variants.get(tag)?;
    let params: Vec<_> = match variant {
        VariantConstructor::Unit => vec![],
        VariantConstructor::Tuple(t) => t.iter().collect(),
        VariantConstructor::Fields(t) => t.iter().map(|(_, ty)| ty).collect(),
    };
    (params.len() == field_count).then_some(params)
}

fn field_type(owner: &EnumType, args: &[Type], ty: &Type) -> Type {
    substitute(ty.clone(), &|name| {
        owner
            .type_params
            .iter()
            .position(|n| n == name)
            .and_then(|i| args.get(i).cloned())
    })
}

// A union of e.g. (int, float) and (int, int) must preserve the
// second shape even when the first would accept it by numeric widening.
// Inspect only native storage here. Trying conversions to rank alternatives
// could run host code, follow a reference or install a storage contract.
fn native_shape(ty: &Type, value: &Value, depth: usize, storage: Option<&Names>) -> bool {
    if depth >= NESTING_LIMIT {
        return false;
    }
    let matches = |child: &Type, item: &Value| native_shape(child, item, depth + 1, storage);
    match (ty, value) {
        _ if unchanged(ty, value) => true,
        // Explicit views can acquire an owner's storage contract for an
        // already matching nominal value. Union ranking stays purely structural.
        (Type::Named(name) | Type::Applied(name, _), Value::Instance(instance)) => {
            storage.is_some_and(|names| names.instance(name, &instance.borrow().class))
        }
        (Type::Named(name), Value::Tag(_, _, _, Some(owner))) => {
            storage.is_some_and(|names| names.enumeration(name, owner))
        }
        (Type::Applied(name, args), Value::Tag(tag, fields, _, Some(owner))) => {
            storage.is_some_and(|names| names.enumeration(name, owner))
                && variant_fields(owner, tag, args, fields.len()).is_some_and(|params| {
                    fields
                        .iter()
                        .zip(params)
                        .all(|(v, ty)| matches(&field_type(owner, args, ty), v))
                })
        }
        (Type::Ref(_), Value::Ref(_)) | (Type::Iterator(_), Value::Iterator(_)) => {
            storage.is_some()
        }
        (Type::Function { .. }, _) if storage.is_some() => value.is_callable(),
        (Type::Union(types), _) => types.iter().any(|ty| matches(ty, value)),
        (Type::Tuple(types), Value::Tuple(items)) => {
            types.len() == items.len()
                && types
                    .iter()
                    .zip(items)
                    .all(|(ty, value)| matches(ty, value))
        }
        (Type::Array(ty), Value::Array(items)) => items
            .try_borrow()
            .is_ok_and(|items| items.iter().all(|value| matches(ty, value))),
        (Type::Array(ty), Value::View(view)) => view
            .snapshot()
            .is_ok_and(|items| items.iter().all(|value| matches(ty, value))),
        (Type::Dict(k, v), Value::Dict(items)) => items.try_borrow().is_ok_and(|items| {
            items
                .iter()
                .all(|(key, value)| matches(k, &value_for_key(key)) && matches(v, value))
        }),
        _ => false,
    }
}

/// Foreign callers have no U expression span for a bad argument. Keep its
/// position on the stack and format it only on a mismatch. Never disclose
/// payloads or mapping keys, or call a host object's display protocol.
#[derive(Clone, Copy)]
enum CheckSite<'a> {
    Value,
    // A data graph that was already copied for a U parameter. Internal
    // links can point at the collection currently being checked.
    Parameter,
    Storage,
    Argument(&'a str),
    Entry(&'a CheckSite<'a>, &'static str, usize),
}

impl CheckSite<'_> {
    fn entry(&self, part: &'static str, index: usize) -> CheckSite<'_> {
        match self {
            Self::Value | Self::Storage | Self::Parameter => *self,
            _ => CheckSite::Entry(self, part, index),
        }
    }

    #[cold]
    fn mismatch(&self, ty: &Type, value: &Value, reason: Option<&str>) -> String {
        let mut message = match self {
            Self::Value | Self::Storage | Self::Parameter => String::new(),
            _ => format!("{self}: "),
        };
        let actual = match value {
            Value::Foreign(object) => object.type_name().unwrap_or_else(|| value.kind()),
            _ => value.kind(),
        };
        message.push_str(&format!("expected {ty}, found {actual}"));
        if let Some(detail) = reason {
            message.push_str(&format!(" ({detail})"));
        } else if matches!(ty, Type::Named(name) if *name == actual)
            && matches!(value, Value::Instance(_))
        {
            message.push_str(" (the names refer to different declarations)");
        }
        message
    }
}

impl fmt::Display for CheckSite<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value | Self::Storage | Self::Parameter => Ok(()),
            Self::Argument(name) => f.write_str(name),
            Self::Entry(parent, part, index) => write!(f, "{parent}[{part}{index}]"),
        }
    }
}

fn container_kind(ty: &Type) -> Option<ContainerKind> {
    match ty {
        Type::Array(_) => Some(ContainerKind::Array),
        Type::Tuple(_) => Some(ContainerKind::Tuple),
        Type::Dict(..) => Some(ContainerKind::Dict),
        _ => None,
    }
}

impl Session {
    pub(super) fn install_core(&self) {
        LazyLock::force(&CONTRACTS);
        for ((name, program), (_, text)) in
            u_syntax::core_programs().iter().zip(u_syntax::CORE_SOURCES)
        {
            if matches!(*name, "primitives.u" | "array.u" | "dict.u") {
                continue;
            }
            let source = Source::new(format!("<core/{name}>"), text.to_string());
            let frame = Frame {
                env: self.prelude.clone(),
                source: source.clone(),
                exports: None,
                top_level: true,
                caught: None,
            };
            if let Err(signal) = self.items(&program.items, &frame) {
                panic!("invalid bundled core {name}: {}", signal.diagnose(&source));
            }
        }
        for &(owner, old, name) in u_syntax::contracts::CORE_ALIASES {
            if owner == "prelude" {
                let value = self.prelude.get(name).expect("missing prelude function");
                self.prelude
                    .define(old, value, true, None)
                    .expect("duplicate prelude alias");
            }
        }
    }
    pub(super) fn option(&self, payload: Option<Value>) -> Value {
        let Some(Value::Enum(owner)) = self.prelude.get("Option") else {
            unreachable!("prelude Option")
        };
        let tag = if payload.is_some() { "Some" } else { "None" };
        Value::Tag(tag.into(), payload.into_iter().collect(), None, Some(owner))
    }
    pub(super) fn array_element_hint(&self, array: &Array) -> Option<Hint> {
        let Hint {
            ty: Type::Array(ty),
            names,
        } = lookup(&self.types.arrays, array)?
        else {
            return None;
        };
        Some(Hint { ty: *ty, names })
    }
    // Check the live storage contract after evaluating arguments. Exact
    // values need only the usual depth reservation. Other conversions can
    // call a host or install a nested contract, so keep just the selected
    // hint and release the table before running them.
    fn collection_item<T>(
        &self,
        table: &TypedAlloc<T>,
        target: &Rc<RefCell<T>>,
        value: Value,
        select: impl FnOnce(&Type) -> Option<&Type>,
    ) -> Result<Value, String> {
        let hint = {
            let allocations = table.borrow();
            let Some((_, hint)) = allocations.get(&(Rc::as_ptr(target) as usize)) else {
                return Ok(value);
            };
            let Some(item) = select(&hint.ty) else {
                return Ok(value);
            };
            if unchanged(item, &value) {
                let _depth = self.reserve_depth(2)?;
                return Ok(value);
            }
            hint.names.hint(item)
        };
        self.coerce_in(&hint.ty, &hint.names, value)
    }
    pub(super) fn array_element(&self, array: &Array, value: Value) -> Result<Value, String> {
        self.collection_item(&self.types.arrays, array, value, |ty| match ty {
            Type::Array(item) => Some(item.as_ref()),
            _ => None,
        })
    }
    /// Keys and values can acquire concrete contracts independently.
    pub(super) fn dict_element_hints(&self, dict: &Dict) -> Option<(Hint, Hint)> {
        let Hint {
            ty: Type::Dict(key, value),
            names,
        } = lookup(&self.types.dicts, dict)?
        else {
            return None;
        };
        if *key == Type::Any && *value == Type::Any {
            return None;
        }
        Some((names.hint(&key), names.hint(&value)))
    }
    pub(super) fn dict_key(&self, dict: &Dict, value: Value) -> Result<Key, String> {
        let checked = self.collection_item(&self.types.dicts, dict, value, |ty| match ty {
            Type::Dict(key, _) => Some(key.as_ref()),
            _ => None,
        })?;
        // The argument already owns its string. Move it into the lookup key.
        match checked {
            Value::Str(text) => Ok(Key::S(text)),
            other => key(&other),
        }
    }
    pub(super) fn dict_element(&self, dict: &Dict, value: Value) -> Result<Value, String> {
        self.collection_item(&self.types.dicts, dict, value, |ty| match ty {
            Type::Dict(_, item) => Some(item.as_ref()),
            _ => None,
        })
    }
    pub(super) fn narrow(&self, ty: Option<&Hint>, value: Value) -> Result<Value, String> {
        if let Some(hint) = ty {
            self.coerce_in(&hint.ty, &hint.names, value)
        } else {
            Ok(value)
        }
    }
    pub(super) fn coerce(&self, ty: &Type, value: Value) -> Result<Value, String> {
        self.coerce_in(ty, &Names::default(), value)
    }
    pub(super) fn coerce_in(
        &self,
        ty: &Type,
        names: &Names,
        value: Value,
    ) -> Result<Value, String> {
        self.coerce_at(ty, names, value, CheckSite::Value)
    }
    pub(super) fn coerce_argument(
        &self,
        ty: &Type,
        names: &Names,
        value: Value,
        source: &Source,
        label: &str,
    ) -> Result<Value, String> {
        let site = if std::ptr::eq(source, &*CALLBACK_SOURCE) {
            if label.is_empty() {
                CheckSite::Value
            } else {
                CheckSite::Argument(label)
            }
        } else if value.has_value_children() {
            CheckSite::Parameter
        } else {
            CheckSite::Value
        };
        self.coerce_at(ty, names, value, site)
    }
    #[inline]
    fn coerce_at(
        &self,
        ty: &Type,
        names: &Names,
        value: Value,
        site: CheckSite<'_>,
    ) -> Result<Value, String> {
        let _depth = self.reserve_depth(2)?;
        if unchanged(ty, &value) {
            return Ok(value);
        }
        if let (Type::Float, Value::Int(n)) = (ty, &value) {
            return Ok(Value::Float(*n as f64));
        }
        self.convert_checked(ty, names, value, site)
    }

    // This function borrows a field of an owned value. For tuples this
    // keeps other fields alive until all checks finish, even on reentry.
    fn coerce_native_array(
        &self,
        ty: &Type,
        element: &Type,
        names: &Names,
        array: &Array,
        site: CheckSite<'_>,
    ) -> Result<Value, String> {
        let known = lookup(&self.types.arrays, array);
        if known
            .as_ref()
            .is_some_and(|h| names.same_type(ty, &h.names, &h.ty))
        {
            return Ok(Value::Array(array.clone()));
        }
        if matches!(site, CheckSite::Parameter)
            && Rc::strong_count(array) > 1
            && known.is_none_or(|h| h.can_refine_to(&names.hint(ty)))
            && array
                .borrow()
                .iter()
                .all(|v| native_shape(element, v, 0, Some(names)))
        {
            return self.reference_value(&names.hint(ty), Value::Array(array.clone()));
        }
        // Exact scalars have no conversion hooks. All entries are at the
        // same depth, so a single child reservation checks the whole row.
        let scalar = matches!(
            element,
            Type::Int | Type::Float | Type::Bool | Type::Str | Type::Unit
        ) && array.borrow().iter().all(|item| unchanged(element, item));
        let typed = if scalar {
            if !array.borrow().is_empty() {
                self.reserve_depth(2)?;
            }
            // No alias or weak observer may see a new storage contract.
            if Rc::strong_count(array) == 1 && Rc::weak_count(array) == 0 {
                array.clone()
            } else {
                Rc::new(RefCell::new(array.borrow().clone()))
            }
        } else {
            // Narrowing a reference can invoke a host getter, which may
            // re-enter U and mutate the original container.
            let mut items = array.borrow().clone();
            for (i, item) in items.iter_mut().enumerate() {
                let input = std::mem::replace(item, Value::Unit);
                *item = self.coerce_at(element, names, input, site.entry("", i))?;
            }
            Rc::new(RefCell::new(items))
        };
        remember(&self.types.arrays, &typed, names.hint(ty));
        Ok(Value::Array(typed))
    }

    fn convert_checked(
        &self,
        ty: &Type,
        names: &Names,
        value: Value,
        site: CheckSite<'_>,
    ) -> Result<Value, String> {
        // Treat an explicit native container as a by-value request. Feed
        // the single snapshot through the normal per-element checks below.
        // A reference must continue to denote the original storage.
        let value = if let Value::Foreign(host) = &value
            && let Some(kind) = container_kind(ty)
        {
            if matches!(site, CheckSite::Storage) {
                return Err(format!("incompatible storage for &{ty}"));
            }
            match host.container_snapshot(kind, &self.context) {
                Ok(snapshot) => snapshot,
                Err(SnapshotError::Unsupported) => return Err(site.mismatch(ty, &value, None)),
                Err(SnapshotError::Rejected(reason)) => {
                    return Err(site.mismatch(ty, &value, Some(reason)));
                }
                Err(SnapshotError::Host(error)) => return Err(error),
            }
        } else {
            value
        };
        let mismatch = || site.mismatch(ty, &value, None);
        if let Type::Named(name) | Type::Applied(name, _) = ty
            && let Some(host) = names.host_type(name)?
        {
            return match host.accepts(&value) {
                Ok(true) => Ok(value),
                Ok(false) => Err(mismatch()),
                Err(detail) => Err(format!("cannot check host type `{ty}`: {detail}")),
            };
        }
        match (ty, &value) {
            (Type::Bool | Type::Int | Type::Float | Type::Str, Value::Foreign(host)) => {
                match (ty, host.primitive()) {
                    (Type::Bool, Some(v @ Value::Bool(_)))
                    | (Type::Int, Some(v @ Value::Int(_)))
                    | (Type::Float, Some(v @ Value::Float(_)))
                    | (Type::Str, Some(v @ Value::Str(_))) => Ok(v),
                    (Type::Float, Some(Value::Int(i))) => Ok(Value::Float(i as f64)),
                    _ => Err(mismatch()),
                }
            }
            (Type::Array(element), Value::Array(array)) => {
                self.coerce_native_array(ty, element, names, array, site)
            }
            (Type::Array(element), Value::View(view)) => {
                view.check()?;
                let hint = names.hint(ty);
                let known = self.types.view_hint(&view.source);
                if **element == Type::Any || known.as_ref().is_some_and(|h| hint.accepts_storage(h))
                {
                    return Ok(value);
                }
                let dynamic = match (&view.source, element.as_ref()) {
                    (ViewSource::Items(d), Type::Tuple(fields)) if fields.len() == 2 => {
                        let owner = names.hint(&Type::Dict(
                            Box::new(fields[0].clone()),
                            Box::new(fields[1].clone()),
                        ));
                        lookup(&self.types.dicts, d).is_none_or(|old| old.can_refine_to(&owner))
                    }
                    _ => known.is_none_or(|known| known.can_refine_to(&hint)),
                };
                if matches!(site, CheckSite::Storage)
                    || (dynamic && native_shape(ty, &value, 0, Some(names)))
                {
                    self.reference_view(&hint, element, view)?;
                    return Ok(value);
                }
                // Numeric widening and other value conversions cannot be
                // implemented by writing back to differently typed slots.
                let array = Rc::new(RefCell::new(view.snapshot()?));
                self.coerce_native_array(ty, element, names, &array, site)
            }
            (Type::Dict(key_ty, item_ty), Value::Dict(d)) => {
                let known = lookup(&self.types.dicts, d);
                if known
                    .as_ref()
                    .is_some_and(|h| names.same_type(ty, &h.names, &h.ty))
                {
                    return Ok(value);
                }
                if matches!(site, CheckSite::Parameter)
                    && Rc::strong_count(d) > 1
                    && known.is_none_or(|h| h.can_refine_to(&names.hint(ty)))
                    && native_shape(ty, &value, 0, Some(names))
                {
                    return self.reference_value(&names.hint(ty), value);
                }
                let mut items = d.borrow().clone();
                for (i, (key, item)) in items.iter_mut().enumerate() {
                    self.coerce_at(key_ty, names, value_for_key(key), site.entry("key ", i))?;
                    let input = std::mem::replace(item, Value::Unit);
                    *item = self.coerce_at(item_ty, names, input, site.entry("value ", i))?;
                }
                let typed = Rc::new(RefCell::new(items));
                remember(&self.types.dicts, &typed, names.hint(ty));
                Ok(Value::Dict(typed))
            }
            (Type::Tuple(types), Value::Tuple(items)) if types.len() == items.len() => items
                .iter()
                .zip(types)
                .enumerate()
                .map(|(i, (item, ty))| {
                    let entry = site.entry("", i);
                    if let (Type::Array(element), Value::Array(array)) = (ty, item) {
                        // Avoid turning a unique array into an aliased one
                        // merely to enter coerce_at for this tuple field.
                        let _depth = self.reserve_depth(2)?;
                        self.coerce_native_array(ty, element, names, array, entry)
                    } else {
                        self.coerce_at(ty, names, item.clone(), entry)
                    }
                })
                .collect::<Result<_, _>>()
                .map(Value::Tuple),
            (Type::Union(types), _) => {
                if let Some(exact) = types.iter().find(|ty| native_shape(ty, &value, 0, None)) {
                    return self.coerce_at(exact, names, value, site);
                }
                // No exact native shape. Preserve the usual declaration-order
                // conversion rules for widening and dynamic alternatives.
                types
                    .iter()
                    .find_map(|ty| self.coerce_at(ty, names, value.clone(), site).ok())
                    .ok_or_else(mismatch)
            }
            (Type::Ref(inner), Value::Ref(place)) => {
                if matches!(inner.as_ref(), Type::Any | Type::Generic(_)) {
                    return Ok(value);
                }
                let hint = names.hint(inner);
                if let Place::Checked(guard) = place {
                    if hint.accepts_storage(&guard.hint) {
                        return Ok(value);
                    }
                    let hint = if guard.hint.accepts_storage(&hint) {
                        hint
                    } else {
                        guard.hint.combined_storage(&hint).ok_or_else(mismatch)?
                    };
                    // A generic function may return a reference to a
                    // previously untyped slot. Validate before specializing.
                    self.reference_value(&hint, guard.target.raw(self)?)?;
                    return Ok(Value::Ref(Place::Checked(Box::new(place::CheckedPlace {
                        target: guard.target.clone(),
                        hint,
                    }))));
                }
                let raw = place.raw(self)?;
                // A generic reference borrows the caller's concrete contract.
                // Keep it on the guard for forwarding and whole-value writes.
                let stored = match &raw {
                    Value::View(v) => self.types.view_hint(&v.source),
                    Value::Array(a) => lookup(&self.types.arrays, a),
                    Value::Dict(d) => lookup(&self.types.dicts, d),
                    _ => None,
                };
                let hint = match stored {
                    Some(h) if hint.accepts_storage(&h) => h,
                    Some(h) if !h.accepts_storage(&hint) => {
                        h.combined_storage(&hint).unwrap_or(hint)
                    }
                    _ => hint,
                };
                self.reference_value(&hint, raw)?;
                Ok(Value::Ref(Place::Checked(Box::new(place::CheckedPlace {
                    target: place.clone(),
                    hint,
                }))))
            }
            (Type::Function { params, result }, _) if value.is_callable() => {
                // A callback passed back by the same host is still a U
                // function. Preserve its earlier checks without a second
                // host conversion or an extra recursive invocation.
                let value = match &value {
                    Value::Foreign(host) => host
                        .checked_callback(&self.context)
                        .map_or(value, Value::CheckedFunction),
                    _ => value,
                };
                if !value.accepts_positional(params.len()) {
                    let count = params.len();
                    let plural = if count == 1 { "" } else { "s" };
                    let reason = format!("cannot accept {count} positional argument{plural}");
                    return Err(site.mismatch(ty, &value, Some(&reason)));
                }
                Ok(CheckedFunction::project(value, names, params, result))
            }
            (Type::Iterator(ty), _)
                if matches!(value, Value::Iterator(_))
                    || matches!(&value, Value::Foreign(host) if host.is_iterator())
                    || matches!(&value, Value::Instance(instance) if instance.borrow().class.implements("Iterator")) =>
            {
                // iter(cursor) and dynamic parameters add no element checks.
                // Reuse the cursor itself, including any existing typed view.
                if matches!(value, Value::Iterator(_))
                    && matches!(ty.as_ref(), Type::Any | Type::Generic(_))
                {
                    return Ok(value);
                }
                let element = names.hint(ty);
                if let Value::Iterator(iter) = &value {
                    let same = matches!(
                        &*iter.borrow(),
                        NativeIterator::Checked(view) if view.element.equivalent(&element)
                    );
                    if same {
                        return Ok(value);
                    }
                }
                let adapter = NativeIterator::Checked(Box::new(CheckedIterator {
                    source: CheckedSource::Ready(value),
                    element: Rc::new(element),
                }));
                Ok(Value::Iterator(Rc::new(RefCell::new(adapter))))
            }
            (Type::Named(name) | Type::Applied(name, _), Value::Instance(instance))
                if names.instance(name, &instance.borrow().class) =>
            {
                if let Type::Applied(_, args) = ty {
                    self.specialize(instance, name, args, names)?;
                }
                Ok(value)
            }
            (Type::Named(name) | Type::Applied(name, _), Value::Foreign(_))
                if names.is_foreign(name) =>
            {
                Ok(value)
            }
            (
                Type::Named(name) | Type::Applied(name, _),
                Value::Tag(tag, fields, disc, Some(owner)),
            ) if names.enumeration(name, owner) => {
                let Type::Applied(_, args) = ty else {
                    return Ok(value);
                };
                let params = variant_fields(owner, tag, args, fields.len()).ok_or_else(mismatch)?;
                let fields = fields
                    .iter()
                    .zip(params)
                    .map(|(field, ty)| {
                        let mut local = names.clone();
                        local.include(ty, &owner.env);
                        let ty = field_type(owner, args, ty);
                        if matches!(site, CheckSite::Storage) {
                            self.reference_value(&local.hint(&ty), field.clone())
                        } else {
                            self.coerce_in(&ty, &local, field.clone())
                        }
                    })
                    .collect::<Result<_, _>>()?;
                Ok(Value::Tag(
                    tag.clone(),
                    fields,
                    disc.clone(),
                    Some(owner.clone()),
                ))
            }
            _ => Err(mismatch()),
        }
    }
}

impl Session {
    // When dynamic storage gains a type, checking a callable, iterator or
    // reference can wrap it in a guard. Keep those guards on the original
    // slots. Inline fields can contain guards too, while child collections
    // install their own checks on their original allocation.
    fn check_stored_child(&self, hint: &Hint, item: &mut Value) -> Result<bool, String> {
        if unchanged(&hint.ty, item) {
            self.reserve_depth(2)?;
            return Ok(false);
        }
        let input = std::mem::replace(item, Value::Unit);
        // Rebuilding an inline tuple or enum of plain data is still a
        // read. Only a leaf that can gain a guard or undergo a foreign
        // conversion needs installation in the original slot.
        fn may_wrap(value: &Value) -> bool {
            match value {
                Value::Tuple(fields) | Value::Tag(_, fields, ..) => fields.iter().any(may_wrap),
                Value::Foreign(_) | Value::Ref(_) | Value::Iterator(_) => true,
                Value::Instance(object) => {
                    let object = object.borrow();
                    object.class.is_callable() || object.class.implements("Iterator")
                }
                _ => value.is_callable(),
            }
        }
        let install = may_wrap(&input);
        *item = self.reference_value(hint, input)?;
        Ok(install)
    }

    fn reference_view(&self, hint: &Hint, element: &Type, view: &ArrayView) -> Result<(), String> {
        view.check()?;
        if matches!(element, Type::Any | Type::Generic(_)) {
            return Ok(());
        }
        if self
            .types
            .view_hint(&view.source)
            .is_some_and(|known| hint.accepts_storage(&known))
        {
            return Ok(());
        }
        match &view.source {
            ViewSource::Array(array) => {
                self.reference_value(hint, Value::Array(array.clone()))?;
            }
            ViewSource::Values(d) | ViewSource::Items(d) => {
                let (key, item) = match &view.source {
                    ViewSource::Values(_) => {
                        let k = match self.types.dict_type(d).as_deref() {
                            Some(Type::Dict(k, _)) => k.as_ref().clone(),
                            _ => Type::Any,
                        };
                        (k, element.clone())
                    }
                    _ => match element {
                        Type::Tuple(fields) if fields.len() == 2 => {
                            (fields[0].clone(), fields[1].clone())
                        }
                        _ => return Err(format!("incompatible storage for &{}", hint.ty)),
                    },
                };
                let owner = hint.names.hint(&Type::Dict(Box::new(key), Box::new(item)));
                self.reference_value(&owner, Value::Dict(d.clone()))?;
            }
        }
        view.check()
    }

    /// References must retain storage identity. In particular, validation
    /// cannot silently widen an int by checking a detached float copy.
    pub(super) fn reference_value(&self, hint: &Hint, value: Value) -> Result<Value, String> {
        let _depth = self.reserve_depth(2)?;
        let bad = || format!("incompatible storage for &{}", hint.ty);
        match (&hint.ty, &value) {
            // Copying a tuple shell must never replace the mutable storage
            // reached through it. Validate each field as a reference.
            (Type::Tuple(types), Value::Tuple(items)) if types.len() == items.len() => types
                .iter()
                .zip(items)
                .map(|(ty, item)| self.reference_value(&hint.names.hint(ty), item.clone()))
                .collect::<Result<_, _>>()
                .map(Value::Tuple),
            (Type::Union(types), _) => {
                let exact = types
                    .iter()
                    .find(|ty| native_shape(ty, &value, 0, Some(&hint.names)));
                if let Some(ty) = exact {
                    return self.reference_value(&hint.names.hint(ty), value);
                }
                types
                    .iter()
                    .find_map(|ty| {
                        self.reference_value(&hint.names.hint(ty), value.clone())
                            .ok()
                    })
                    .ok_or_else(bad)
            }
            (Type::Array(ty), Value::View(view)) => {
                self.reference_view(hint, ty, view)?;
                Ok(value)
            }
            (Type::Array(ty), Value::Array(array)) => {
                if let Some(known) = lookup(&self.types.arrays, array) {
                    if hint.accepts_storage(&known) {
                        return Ok(value);
                    }
                    if !known.accepts_storage(hint) {
                        let both = known.combined_storage(hint).ok_or_else(bad)?;
                        return self.reference_value(&both, value);
                    }
                }
                let child = hint.names.hint(ty);
                let valid = self.slots.watch_order(array);
                let mut items = array.borrow().clone();
                let mut install = false;
                for item in &mut items {
                    install |= self.check_stored_child(&child, item)?;
                }
                if !valid.get() || array.borrow().len() != items.len() {
                    return Err("array modified while checking reference storage".into());
                }
                if install {
                    self.slots.replaced(array);
                    std::mem::swap(&mut *array.borrow_mut(), &mut items);
                }
                remember(&self.types.arrays, array, hint.clone());
                Ok(value)
            }
            (Type::Dict(k, v), Value::Dict(dict)) => {
                if let Some(known) = lookup(&self.types.dicts, dict) {
                    if hint.accepts_storage(&known) {
                        return Ok(value);
                    }
                    if !known.accepts_storage(hint) {
                        let both = known.combined_storage(hint).ok_or_else(bad)?;
                        return self.reference_value(&both, value);
                    }
                }
                let child = hint.names.hint(v);
                let valid = self.slots.watch_order(dict);
                let mut items = dict.borrow().clone();
                let mut install = false;
                for (key, item) in &mut items {
                    self.coerce_in(k, &hint.names, value_for_key(key))?;
                    install |= self.check_stored_child(&child, item)?;
                }
                if !valid.get() || dict.borrow().len() != items.len() {
                    return Err("dictionary modified while checking reference storage".into());
                }
                if install {
                    self.slots.replaced(dict);
                    std::mem::swap(&mut *dict.borrow_mut(), &mut items);
                }
                remember(&self.types.dicts, dict, hint.clone());
                Ok(value)
            }
            (Type::Float, Value::Int(_)) => Err(bad()),
            _ => self.coerce_at(&hint.ty, &hint.names, value, CheckSite::Storage),
        }
    }
}
