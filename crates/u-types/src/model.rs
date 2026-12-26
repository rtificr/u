//! Resolved types. Only a name bound by a declaration is a generic.
//! A checker-private suffix distinguishes declarations in different scopes.
//! The public analysis and diagnostic renderings expose source spellings.
use super::StoredCallable;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use u_syntax::{TypeExpr, TypeExprKind};

pub(super) const TYPE_NODE_LIMIT: usize = 8192;

pub fn source_name(name: &str) -> &str {
    name.split_once('#').map_or(name, |(prefix, _)| prefix)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    /// An explicit dynamic boundary, such as a foreign object.
    Any,
    /// No path reaches the use of this expression.
    Never,
    /// Internal guard against exponential generic expansion. This never
    /// describes a runtime value and is diagnosed before leaving the checker.
    #[doc(hidden)]
    TooComplex,
    /// Each alternative has to satisfy a consumer independently.
    Union(Vec<Type>),
    Ref(Box<Type>),
    Array(Box<Type>),
    Dict(Box<Type>, Box<Type>),
    Iterator(Box<Type>),
    Tuple(Vec<Type>),
    Function {
        /// An empty parameter label denotes an anonymous function type.
        params: Vec<(String, Type)>,
        result: Box<Type>,
    },
    /// An inferred callable with extra parameter or intrinsic conventions.
    #[doc(hidden)]
    Callable(Arc<StoredCallable>),
    Generic(String),
    Applied(String, Vec<Type>),
    Named(String),
    /// A class or enum object, distinct from an instance.
    Object(String),
    Module(String),
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn list<'a>(
            f: &mut fmt::Formatter<'_>,
            values: impl Iterator<Item = &'a Type>,
            sep: &str,
        ) -> fmt::Result {
            for (n, value) in values.enumerate() {
                if n != 0 {
                    f.write_str(sep)?;
                }
                write!(f, "{value}")?;
            }
            Ok(())
        }
        match self {
            Self::Int => f.write_str("int"),
            Self::Float => f.write_str("float"),
            Self::Bool => f.write_str("bool"),
            Self::Str => f.write_str("str"),
            Self::Unit => f.write_str("()"),
            Self::Any => f.write_str("any"),
            Self::Never => f.write_str("never"),
            Self::TooComplex => f.write_str("<type exceeds the inference limit>"),
            Self::Union(items) => list(f, items.iter(), " | "),
            Self::Ref(element) if matches!(**element, Self::Ref(_)) => write!(f, "& {element}"),
            Self::Ref(element) => write!(f, "&{element}"),
            Self::Array(element) => write!(f, "[{element}]"),
            Self::Dict(key, value) => write!(f, "dict<{key}, {value}>"),
            Self::Iterator(element) => write!(f, "Iterator<{element}>"),
            Self::Tuple(items) => {
                f.write_str("(")?;
                list(f, items.iter(), ", ")?;
                if items.len() == 1 {
                    f.write_str(",")?;
                }
                f.write_str(")")
            }
            Self::Callable(value) => value.signature().fmt(f),
            Self::Function { params, result } => {
                f.write_str("fn(")?;
                list(f, params.iter().map(|(_, t)| t), ", ")?;
                write!(f, ") -> {result}")
            }
            Self::Applied(name, arguments) => {
                write!(f, "{}<", source_name(name))?;
                list(f, arguments.iter(), ", ")?;
                f.write_str(">")
            }
            Self::Named(name) | Self::Generic(name) => f.write_str(source_name(name)),
            Self::Object(name) => write!(f, "type {}", source_name(name)),
            Self::Module(name) => write!(f, "module {}", source_name(name)),
        }
    }
}

/// Parse an already validated annotation for host-side boundary checks.
/// Invalid host input yields a nominal name that cannot match a primitive.
/// Source checking resolves the original spanned trees against lexical scopes.
pub fn parse_type(text: &str) -> Type {
    u_syntax::parse_type_expr(text).map_or_else(
        |_| Type::Named(text.into()),
        |tree| from_tree(&tree, &mut |_, name, args| Type::named(name, args)),
    )
}

pub(crate) fn from_tree(
    tree: &TypeExpr,
    resolve: &mut impl FnMut(&TypeExpr, &str, Vec<Type>) -> Type,
) -> Type {
    match &tree.kind {
        TypeExprKind::Named(name, args) => {
            let arguments = args.iter().map(|arg| from_tree(arg, resolve)).collect();
            resolve(tree, name, arguments)
        }
        TypeExprKind::Ref(elem) => Type::Ref(Box::new(from_tree(elem, resolve))),
        TypeExprKind::Array(elem) => Type::Array(Box::new(from_tree(elem, resolve))),
        TypeExprKind::Tuple(items) if items.is_empty() => Type::Unit,
        TypeExprKind::Tuple(items) => {
            Type::Tuple(items.iter().map(|t| from_tree(t, resolve)).collect())
        }
        TypeExprKind::Function(params, result) => Type::Function {
            params: params
                .iter()
                .map(|p| (String::new(), from_tree(p, resolve)))
                .collect(),
            result: Box::new(from_tree(result, resolve)),
        },
    }
}

impl Type {
    pub(crate) fn named(name: &str, args: Vec<Type>) -> Self {
        match (name, args.as_slice()) {
            ("int", []) => Self::Int,
            ("float", []) => Self::Float,
            ("bool", []) => Self::Bool,
            ("str", []) => Self::Str,
            ("any", []) => Self::Any,
            ("Array", [element]) => Self::Array(Box::new(element.clone())),
            ("dict" | "Dict", [k, v]) => Self::Dict(Box::new(k.clone()), Box::new(v.clone())),
            ("Iterator", [element]) => Self::Iterator(Box::new(element.clone())),
            (_, []) => Self::Named(name.into()),
            _ => Self::Applied(name.into(), args),
        }
    }

    pub(crate) fn map_children(&self, mut map: impl FnMut(&Self) -> Self) -> Self {
        match self {
            Self::Array(t) => Self::Array(Box::new(map(t))),
            Self::Iterator(t) => Self::Iterator(Box::new(map(t))),
            Self::Ref(t) => Self::Ref(Box::new(map(t))),
            Self::Dict(k, v) => Self::Dict(Box::new(map(k)), Box::new(map(v))),
            Self::Tuple(ts) => Self::Tuple(ts.iter().map(map).collect()),
            Self::Union(ts) => Self::Union(ts.iter().map(map).collect()),
            Self::Applied(n, ts) => Self::Applied(n.clone(), ts.iter().map(map).collect()),
            Self::Function { params, result } => Self::Function {
                params: params
                    .iter()
                    .map(|(name, t)| (name.clone(), map(t)))
                    .collect(),
                result: Box::new(map(result)),
            },
            _ => self.clone(),
        }
    }
    pub(crate) fn map_owners(&self, map: &impl Fn(&str) -> String) -> Self {
        match self {
            Self::Callable(value) => Self::Callable(Arc::new(value.map_owners(map))),
            Self::Named(name) => Self::Named(map(name)),
            Self::Applied(name, args) => {
                Self::Applied(map(name), args.iter().map(|t| t.map_owners(map)).collect())
            }
            Self::Object(name) => Self::Object(map(name)),
            Self::Module(name) => Self::Module(map(name)),
            _ => self.map_children(|t| t.map_owners(map)),
        }
    }
    pub(crate) fn public(&self) -> Self {
        match self {
            Self::Callable(value) => value.signature().public(),
            Self::Named(n) => Self::Named(source_name(n).into()),
            Self::Applied(n, args) => Self::Applied(
                source_name(n).into(),
                args.iter().map(Self::public).collect(),
            ),
            Self::Object(n) => Self::Object(source_name(n).into()),
            Self::Module(n) => Self::Module(source_name(n).into()),
            Self::Union(items) if items.iter().any(Self::has_callable) => {
                items.iter().map(Self::public).fold(Self::Never, Self::join)
            }
            _ => self.map_children(Self::public),
        }
    }
    /// The declaration shape supplies context for omitted lambda inputs.
    /// The calling convention is checked separately on assignment.
    pub(super) fn function_shape(&self) -> Option<&Self> {
        match self {
            Self::Callable(value) => Some(value.signature()),
            Self::Function { .. } => Some(self),
            _ => None,
        }
    }
    pub(super) fn has_callable(&self) -> bool {
        match self {
            Self::Callable(_) | Self::Function { .. } => true,
            Self::Ref(t) | Self::Iterator(t) | Self::Array(t) => t.has_callable(),
            Self::Dict(a, b) => a.has_callable() || b.has_callable(),
            Self::Tuple(ts) | Self::Union(ts) | Self::Applied(_, ts) => {
                ts.iter().any(Self::has_callable)
            }
            _ => false,
        }
    }
    pub(crate) fn distinguish(&self, other: &Self) -> (String, String) {
        fn qualified(ty: &Type) -> String {
            ty.map_owners(&|name| name.replace('#', " at ")).to_string()
        }
        let labels = (self.to_string(), other.to_string());
        if labels.0 == labels.1 && self != other {
            (qualified(self), qualified(other))
        } else {
            labels
        }
    }
    // Inferred types can grow across a sequence of individually shallow
    // declarations (for example x1=(x0,x0), x2=(x1,x1), ...).
    pub(crate) fn within_limits(&self) -> bool {
        let mut budget = TYPE_NODE_LIMIT;
        self.fits(None, 0, &mut budget)
    }
    /// Charge one projected child before copying its type.
    pub(super) fn fits_child(&self, budget: &mut usize) -> bool {
        self.fits(None, 1, budget)
    }
    /// Charge a variadic row as each field is inferred. A repeated nested
    /// element must not allocate many copies before the final size check.
    pub(super) fn bounded_tuple(items: impl IntoIterator<Item = Option<Self>>) -> Option<Self> {
        let mut budget = TYPE_NODE_LIMIT - 1;
        let mut fields = Vec::new();
        for item in items {
            let item = item?;
            if !item.fits_child(&mut budget) {
                return None;
            }
            fields.push(item);
        }
        Some(if fields.is_empty() {
            Self::Unit
        } else {
            Self::Tuple(fields)
        })
    }

    /// A tuple repeat has a statically knowable, nonempty shape only for
    /// positive literals. A runtime empty tuple is distinct from U unit.
    pub(super) fn repeat_tuple(fields: &[Self], count: Option<i64>) -> Self {
        let Some(size) = count
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| fields.len().checked_mul(n))
            .filter(|n| (1..TYPE_NODE_LIMIT).contains(n))
        else {
            return Self::Any;
        };
        Self::bounded_tuple(fields.iter().cycle().take(size).cloned().map(Some))
            .unwrap_or(Self::Any)
    }

    /// Check the cost of projecting a variadic element onto a fixed-arity
    /// callback before allocating many copies of a nested parameter type.
    pub(crate) fn fits_repeated(&self, count: usize) -> bool {
        let mut budget = TYPE_NODE_LIMIT;
        (0..count).all(|_| self.fits(None, 1, &mut budget))
    }
    fn fits(
        &self,
        values: Option<&HashMap<String, Self>>,
        depth: usize,
        budget: &mut usize,
    ) -> bool {
        if depth > 64 || *budget == 0 || matches!(self, Self::TooComplex) {
            return false;
        }
        if let Self::Generic(name) = self
            && let Some(replacement) = values.and_then(|v| v.get(name))
        {
            return replacement.fits(None, depth, budget);
        }
        if let Self::Callable(value) = self {
            let outer = values.map(|substitutions| value.outer(substitutions));
            let values = outer.as_deref();
            return value.signature().fits(values, depth, budget)
                && value
                    .0
                    .dict_value
                    .as_ref()
                    .is_none_or(|ty| ty.fits(values, depth + 1, budget));
        }
        *budget -= 1;
        let mut child = |ty: &Type| ty.fits(values, depth + 1, budget);
        match self {
            Self::Array(t) | Self::Iterator(t) | Self::Ref(t) => child(t),
            Self::Dict(k, v) => child(k) && child(v),
            Self::Tuple(ts) | Self::Union(ts) | Self::Applied(_, ts) => ts.iter().all(child),
            Self::Function { params, result } => {
                child(result) && params.iter().all(|(_, t)| child(t))
            }
            _ => true,
        }
    }
    pub(crate) fn substitute(&self, values: &HashMap<String, Self>) -> Self {
        fn apply(ty: &Type, values: &HashMap<String, Type>) -> Type {
            if let Type::Generic(n) = ty
                && let Some(replacement) = values.get(n)
            {
                return replacement.clone();
            }
            if let Type::Callable(value) = ty {
                let outer = value.outer(values);
                if outer.is_empty() {
                    return ty.clone();
                }
                let mut binding = value.0.clone();
                binding.ty = apply(value.signature(), &outer);
                if let Some(ty) = &binding.dict_value {
                    binding.dict_value = Some(Arc::new(apply(ty, &outer)));
                }
                return Type::Callable(Arc::new(StoredCallable(binding)));
            }
            ty.map_children(|t| apply(t, values))
        }
        if values.is_empty() {
            return self.clone();
        }
        // Check before copying: a large tuple containing the same generic
        // repeatedly must never allocate the Cartesian product of its inputs.
        let mut budget = TYPE_NODE_LIMIT;
        if !self.fits(Some(values), 0, &mut budget) {
            return Self::TooComplex;
        }
        apply(self, values)
    }
    pub(crate) fn owner(&self) -> Option<&str> {
        match self {
            Self::Named(name) | Self::Applied(name, _) => Some(name),
            Self::Int => Some("int"),
            Self::Float => Some("float"),
            Self::Bool => Some("bool"),
            Self::Str => Some("str"),
            Self::Array(_) => Some("Array"),
            Self::Dict(_, _) => Some("Dict"),
            Self::Iterator(_) => Some("Iterator"),
            _ => None,
        }
    }
    pub(crate) fn args(&self) -> Vec<Type> {
        match self {
            Self::Applied(_, args) => args.clone(),
            Self::Array(elem) | Self::Iterator(elem) => vec![*elem.clone()],
            Self::Dict(k, v) => vec![*k.clone(), *v.clone()],
            _ => Vec::new(),
        }
    }

    pub(crate) fn join(self, other: Type) -> Self {
        if self == other || matches!(other, Self::Never) {
            return self;
        }
        if matches!(self, Self::Never) {
            return other;
        }
        let mut items = match self {
            Self::Union(ts) => ts,
            t => vec![t],
        };
        match other {
            Self::Union(ts) => {
                for t in ts {
                    if !items.contains(&t) {
                        items.push(t);
                    }
                }
            }
            t if !items.contains(&t) => items.push(t),
            _ => {}
        }
        Self::Union(items)
    }
    pub(crate) fn is_key(&self) -> bool {
        match self {
            Self::Int | Self::Bool | Self::Str | Self::Any | Self::Generic(_) | Self::Never => true,
            Self::Union(items) => items.iter().all(Self::is_key),
            _ => false,
        }
    }
}
