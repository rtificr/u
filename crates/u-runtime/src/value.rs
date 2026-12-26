mod host;
mod prefix;
pub use host::HostLayer;

use super::*;

pub(crate) type Array = Rc<RefCell<Vec<Value>>>;
pub(crate) type Dict = Rc<RefCell<IndexMap<Key, Value>>>;
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    I(i64),
    B(bool),
    S(String),
}
/// Identity for runtime-backed prelude functions. Dispatch must not depend
/// on optimizers preserving distinct machine addresses for individual bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    Print,
    Int,
    Float,
    Bool,
    Str,
    Abs,
    Len,
    Assert,
    Range,
    Iter,
    Next,
    Map,
    Filter,
    Enumerate,
    Batched,
    Zip,
    Collect,
    Sorted,
    Reversed,
    Sum,
    Min,
    Max,
    Any,
    All,
}

#[derive(Clone)]
pub enum Value {
    Builtin(Builtin),
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Unit,
    Array(Rc<RefCell<Vec<Value>>>),
    View(ArrayView),
    Dict(Rc<RefCell<IndexMap<Key, Value>>>),
    Tuple(Vec<Value>),
    Ellipsis,
    Slice {
        start: Option<Box<Value>>,
        stop: Option<Box<Value>>,
        step: Option<Box<Value>>,
    },
    Ref(Place),
    Function(Rc<Function>),
    Native(fn(Vec<Value>) -> Result<Value, String>),
    Method(Box<Value>, String),
    UnboundMethod(MethodOwner, String),
    Class(Rc<Class>),
    Interface(Rc<Interface>),
    CheckedFunction(Rc<CheckedFunction>),
    Enum(Rc<EnumType>),
    Instance(Rc<RefCell<Instance>>),
    BoundMethod(Rc<RefCell<Instance>>, Rc<Function>, Rc<Class>),
    BoundEnumMethod(Box<Value>, Rc<Function>),
    Super(Rc<RefCell<Instance>>, Rc<Class>),
    Tag(String, Vec<Value>, Option<Box<Value>>, Option<Rc<EnumType>>),
    TagConstructor(String, VariantConstructor, Option<Box<Value>>, Rc<EnumType>),
    Iterator(Rc<RefCell<NativeIterator>>),
    IteratorNext(Rc<RefCell<NativeIterator>>),
    Foreign(Rc<dyn ForeignValue>),
    Module(Rc<RefCell<module::Module>>),
}

/// An unbound function retains the declaration, never a particular instance.
#[derive(Clone)]
pub enum MethodOwner {
    Native(&'static str),
    Class(Rc<Class>),
    Interface(Rc<Interface>),
}

pub struct EnumType {
    pub(crate) host_id: std::cell::OnceCell<usize>,
    pub(crate) env: Env,
    pub(crate) name: String,
    pub(crate) type_params: Vec<String>,
    pub(crate) variants: IndexMap<String, (VariantConstructor, Option<Value>)>,
    pub(crate) methods: HashMap<String, Rc<Function>>,
}
impl EnumType {
    pub(crate) fn constructor(self: &Rc<Self>, name: &str) -> Option<Value> {
        let (kind, discriminator) = self.variants.get(name)?;
        let tag = name.to_owned();
        let disc = discriminator.clone().map(Box::new);
        Some(match kind {
            VariantConstructor::Unit => Value::Tag(tag, vec![], disc, Some(self.clone())),
            kind => Value::TagConstructor(tag, kind.clone(), disc, self.clone()),
        })
    }
}
#[derive(Clone)]
pub enum VariantConstructor {
    Unit,
    Tuple(Vec<Type>),
    Fields(Vec<(String, Type)>),
}
pub struct CheckedIterator {
    pub(crate) source: CheckedSource,
    pub(crate) element: Rc<Hint>,
}

impl Drop for CheckedIterator {
    fn drop(&mut self) {
        // Releasing a deep, unexhausted chain must be as stack safe as
        // pulling it. Stop as soon as another alias owns the next cursor.
        let mut source = std::mem::replace(&mut self.source, CheckedSource::Exhausted);
        while let CheckedSource::Ready(Value::Iterator(next)) = source {
            let Ok(cell) = Rc::try_unwrap(next) else {
                break;
            };
            let NativeIterator::Checked(mut view) = cell.into_inner() else {
                break;
            };
            source = std::mem::replace(&mut view.source, CheckedSource::Exhausted);
        }
    }
}

// A callback can pass the checked cursor through another typed boundary
// during next(). Only the source is suspended, never the element contract.
pub(crate) enum CheckedSource {
    Ready(Value),
    Function(Box<generator::Cursor>),
    Pulling,
    Exhausted,
}

/// Suspended comprehension. A level holds the environment in which its
/// iterable was opened and its one live cursor. No yielded values are buffered.
pub struct GeneratorIterator {
    pub(super) element: Expr,
    pub(super) clauses: Vec<u_syntax::ComprehensionClause>,
    pub(super) levels: Vec<(Frame, Value)>,
    // Only empty, detached storage. All live edges remain in levels.
    pub(super) row: control::Row,
    pub(super) projection: Option<Box<bytecode::Projection>>,
}

pub enum NativeIterator {
    Generator(Box<GeneratorIterator>),
    /// Common two-input, non-strict adapter.
    Zip(Box<(Value, Value)>),
    ZipMany {
        sources: Box<[Value]>,
        strict: bool,
    },
    Map {
        function: Box<Value>,
        sources: Box<[Value]>,
        strict: bool,
    },
    Filter(Box<(Value, Value)>),
    Until(Box<(Value, Value)>),
    Enumerate(Box<Value>, Option<i64>),
    Batched {
        source: Box<Value>,
        n: std::num::NonZeroUsize,
        strict: bool,
    },
    /// A protocol callback is currently pulling this cursor.
    Advancing,
    Checked(Box<CheckedIterator>),
    Range(std::ops::Range<i64>),
    Stepped {
        next: i64,
        end: i64,
        step: i64,
    },
    Values(std::vec::IntoIter<Value>),
    BackValues(std::vec::IntoIter<Value>),
    BackText(String),
    Text(String, usize),
}
impl NativeIterator {
    #[inline]
    pub(super) fn stepped_head(next: i64, end: i64, step: i64) -> Option<i64> {
        ((step > 0 && next < end) || (step < 0 && next > end)).then_some(next)
    }

    /// The scalar VM consumes the same cursor without materializing a
    /// general-purpose Value on every step.
    pub(super) fn advance_range(&mut self) -> Option<i64> {
        match self {
            Self::Range(r) => r.next(),
            Self::Stepped { next, end, step } => {
                let value = Self::stepped_head(*next, *end, *step)?;
                // A stride past i64's boundary also passes every valid end.
                *next = value.checked_add(*step).unwrap_or(*end);
                Some(value)
            }
            _ => unreachable!("expected a range cursor"),
        }
    }

    pub(super) fn advance(&mut self) -> Option<Value> {
        match self {
            Self::Generator(_)
            | Self::Checked(_)
            | Self::Map { .. }
            | Self::Filter(_)
            | Self::Until(_)
            | Self::Zip(_)
            | Self::ZipMany { .. }
            | Self::Enumerate(..)
            | Self::Batched { .. }
            | Self::Advancing => {
                unreachable!("adapters pull through their source")
            }
            Self::Range(_) | Self::Stepped { .. } => self.advance_range().map(Value::Int),
            Self::Values(v) => v.next(),
            Self::BackValues(v) => v.next_back(),
            Self::BackText(text) => text.pop().map(|ch| Value::Str(ch.into())),
            Self::Text(text, offset) => {
                let ch = text.get(*offset..)?.chars().next()?;
                *offset += ch.len_utf8();
                Some(Value::Str(ch.into()))
            }
        }
    }
}

fn format_values(
    f: &mut fmt::Formatter<'_>,
    items: &[Value],
    open: char,
    close: char,
) -> fmt::Result {
    write!(f, "{open}")?;
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            f.write_str(", ")?;
        }
        fmt::Display::fmt(item, f)?;
    }
    write!(f, "{close}")
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(v) => write!(f, "{v}"),
            Self::Float(v) => write!(f, "{v}"),
            Self::Bool(v) => write!(f, "{v}"),
            Self::Str(v) => write!(f, "{v}"),
            Self::Unit => write!(f, "()"),
            // Formatting an opaque value may invoke user code, including a
            // callback that mutates this same collection. Release the borrow
            // before formatting any element.
            Self::Array(v) => {
                let items = v.borrow().clone();
                format_values(f, &items, '[', ']')
            }
            Self::View(view) => match view.snapshot() {
                Ok(items) => format_values(f, &items, '[', ']'),
                Err(_) => f.write_str("<invalidated array view>"),
            },
            Self::Dict(v) => {
                let items = v.borrow().clone();
                f.write_str("{")?;
                for (i, (key, value)) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{}: {value}", show_key(key))?;
                }
                f.write_str("}")
            }
            Self::Tuple(v) if v.len() == 1 => write!(f, "({},)", v[0]),
            Self::Tuple(v) => format_values(f, v, '(', ')'),
            Self::Ellipsis => write!(f, "..."),
            Self::Slice { .. } => write!(f, "<slice>"),
            Self::Ref(_) => write!(f, "<reference>"),
            Self::Function(_) | Self::CheckedFunction(_) => write!(f, "<function>"),
            Self::Builtin(_) | Self::Native(_) => write!(f, "<native function>"),
            Self::Method(_, _) => write!(f, "<method>"),
            Self::UnboundMethod(owner, method) => {
                write!(f, "<function {}::{method}>", owner.name())
            }
            Self::Interface(interface) => write!(f, "<interface {}>", interface.name),
            Self::Class(class) => write!(f, "<class {}>", class.name),
            Self::Enum(enumeration) => write!(f, "<enum {}>", enumeration.name),
            Self::Instance(instance) => write!(f, "<{}>", instance.borrow().class.name),
            Self::BoundMethod(_, _, _) | Self::BoundEnumMethod(_, _) | Self::Super(_, _) => {
                write!(f, "<method>")
            }
            Self::Tag(name, values, _, _) if values.is_empty() => write!(f, "{name}"),
            Self::Tag(name, values, _, _) => {
                f.write_str(name)?;
                format_values(f, values, '(', ')')
            }
            Self::TagConstructor(name, _, _, _) => write!(f, "<variant {name}>"),
            Self::Iterator(_) => write!(f, "<iterator>"),
            Self::IteratorNext(_) => write!(f, "<iterator next>"),
            Self::Foreign(value) => write!(f, "{}", value.display()),
            Self::Module(_) => write!(f, "<module>"),
        }
    }
}
impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
fn show_key(k: &Key) -> String {
    match k {
        Key::I(v) => v.to_string(),
        Key::B(v) => v.to_string(),
        Key::S(v) => format!("\"{v}\""),
    }
}

impl Key {
    pub(crate) fn into_value(self) -> Value {
        match self {
            Key::I(value) => Value::Int(value),
            Key::B(value) => Value::Bool(value),
            Key::S(value) => Value::Str(value),
        }
    }
}

pub(crate) fn value_for_key(key: &Key) -> Value {
    key.clone().into_value()
}

impl Value {
    /// Integer positions allow a host's lossless index protocol. It may
    /// re-enter U, so convert before borrowing storage or measuring its size.
    pub(crate) fn integer_index(&self, diagnostic: &'static str) -> Result<i64, String> {
        match self {
            Value::Int(n) => Ok(*n),
            Value::Foreign(object) => object.as_index(),
            _ => Err(diagnostic.into()),
        }
    }
}

pub(crate) fn key(v: &Value) -> Result<Key, String> {
    match v {
        Value::Int(v) => Ok(Key::I(*v)),
        Value::Bool(v) => Ok(Key::B(*v)),
        Value::Str(v) => Ok(Key::S(v.clone())),
        _ => Err("dictionary keys must be int, bool, or str".into()),
    }
}
fn copy_items(items: &[Value]) -> Vec<Value> {
    let mut values = Vec::with_capacity(items.len());
    for item in items {
        values.push(copy(item));
    }
    values
}

#[inline]
pub(crate) fn copy(v: &Value) -> Value {
    if let Some(scalar) = ops::Scalar::from_value(v) {
        scalar.value()
    } else {
        copy_other(v)
    }
}

fn copy_other(v: &Value) -> Value {
    match v {
        Value::Array(items) => Value::Array(Rc::new(RefCell::new(copy_items(&items.borrow())))),
        Value::View(view) => {
            // Normal evaluation checks validity before copying. If a host
            // retained an invalid view, keep its error until the next read.
            let Ok(mut items) = view.snapshot() else {
                return v.clone();
            };
            items.iter_mut().for_each(Value::detach);
            Value::Array(Rc::new(RefCell::new(items)))
        }
        Value::Dict(dict) => {
            let mut values = IndexMap::new();
            for (key, value) in dict.borrow().iter() {
                values.insert(key.clone(), copy(value));
            }
            Value::Dict(Rc::new(RefCell::new(values)))
        }
        Value::Tuple(items) => Value::Tuple(copy_items(items)),
        Value::Tag(name, fields, disc, owner) => Value::Tag(
            name.clone(),
            copy_items(fields),
            disc.clone(),
            owner.clone(),
        ),
        _ => v.clone(),
    }
}

/// A temporary array can donate its backing allocation. Its children
/// still need independent ownership (a host can supply a unique outer
/// array containing aliased rows).
pub(crate) fn snapshot_items(array: Array) -> Vec<Value> {
    match Rc::try_unwrap(array) {
        Ok(items) => {
            let mut items = items.into_inner();
            items.iter_mut().for_each(Value::detach);
            items
        }
        Err(array) => copy_items(&array.borrow()),
    }
}

impl Value {
    /// Only containers with value semantics need recursive visits. An
    /// object or a reference is a leaf, even when it points to an array.
    #[inline]
    pub(super) fn has_value_children(&self) -> bool {
        matches!(
            self,
            Self::Array(_) | Self::View(_) | Self::Dict(_) | Self::Tuple(_) | Self::Tag(..)
        )
    }

    /// In-place counterpart of copy() for an already owned Value. Reuse
    /// storage only when no strong alias or weak observer (including a
    /// typed storage contract) can see it. References and objects keep
    /// their identity, just as in copy().
    #[inline]
    pub(crate) fn detach(&mut self) {
        if self.has_value_children() {
            self.detach_children();
        }
    }

    fn detach_children(&mut self) {
        match self {
            Value::View(_) => *self = copy(self),
            Value::Array(array) => match Rc::get_mut(array) {
                Some(items) => items.get_mut().iter_mut().for_each(Value::detach),
                None => *self = copy(self),
            },
            Value::Dict(dict) => match Rc::get_mut(dict) {
                Some(items) => items.get_mut().values_mut().for_each(Value::detach),
                None => *self = copy(self),
            },
            Value::Tuple(items) | Value::Tag(_, items, ..) => {
                items.iter_mut().for_each(Value::detach)
            }
            _ => (),
        }
    }

    /// Repeated wrapping inside a loop can exceed the parser's nesting bound
    /// even when every expression is small. Only value-semantic children
    /// recurse on copy, so ordinary object graphs and references stop here.
    pub(crate) fn check_depth(&self) -> Result<(), String> {
        self.check_depth_at(0)
    }

    /// Include enclosing value containers when validating a pending insert.
    pub(super) fn check_depth_at(&self, depth: usize) -> Result<(), String> {
        self.check_tree::<false>(depth, None).map(|_| ())
    }

    // A shallow copy can contain the destination itself. Value-semantic
    // children must remain acyclic for ordinary reads and formatting. An
    // explicit reference or U object still ends the traversal.
    pub(super) fn check_destination<T>(&self, target: &Rc<RefCell<T>>) -> Result<(), String> {
        self.check_tree::<false>(1, Some(Rc::as_ptr(target) as usize))
            .map(|_| ())
    }

    /// Discover whether the argument needs an object graph while doing
    /// the normal depth check. Primitive batches never need a graph map.
    pub(super) fn check_argument(&self) -> Result<bool, String> {
        self.check_tree::<true>(0, None)
    }

    fn check_tree<const FIND_OBJECTS: bool>(
        &self,
        depth: usize,
        target: Option<usize>,
    ) -> Result<bool, String> {
        if depth > NESTING_LIMIT {
            return Err("U value nesting limit exceeded".into());
        }
        let child = |found: bool, item: &Value| {
            if depth == NESTING_LIMIT || item.has_value_children() {
                item.check_tree::<FIND_OBJECTS>(depth + 1, target)
                    .map(|nested| found || nested)
            } else {
                Ok(found || (FIND_OBJECTS && matches!(item, Self::Instance(_))))
            }
        };
        match self {
            Value::View(view) => {
                view.check()?;
                // Every order visits exactly the captured prefix. The order
                // is immaterial for depth checks, so avoid making a snapshot.
                let len = view.len();
                match &view.source {
                    ViewSource::Array(a) => {
                        if target == Some(Rc::as_ptr(a) as usize) {
                            return Err("cannot create a cycle through array values".into());
                        }
                        a.borrow().iter().take(len).try_fold(false, child)
                    }
                    ViewSource::Values(d) | ViewSource::Items(d) => {
                        if target == Some(Rc::as_ptr(d) as usize) {
                            return Err("cannot create a cycle through dictionary values".into());
                        }
                        let entries = d.borrow();
                        let mut values = entries.values().take(len);
                        if matches!(view.source, ViewSource::Items(_)) {
                            values.try_fold(false, |found, v| {
                                v.check_tree::<FIND_OBJECTS>(depth + 2, target)
                                    .map(|nested| found || nested)
                            })
                        } else {
                            values.try_fold(false, child)
                        }
                    }
                }
            }
            Value::Array(a) if target == Some(Rc::as_ptr(a) as usize) => {
                Err("cannot create a cycle through array values".into())
            }
            Value::Dict(d) if target == Some(Rc::as_ptr(d) as usize) => {
                Err("cannot create a cycle through dictionary values".into())
            }
            Value::Array(a) => a.borrow().iter().try_fold(false, child),
            Value::Dict(d) => d.borrow().values().try_fold(false, child),
            Value::Tuple(items) | Value::Tag(_, items, ..) => items.iter().try_fold(false, child),
            _ => Ok(FIND_OBJECTS && matches!(self, Self::Instance(_))),
        }
    }
    /// Query an explicit U implementation without invoking user code. Host
    /// adapters use this to distinguish iterators from ordinary instances.
    pub fn implements_interface(&self, name: &str) -> bool {
        matches!(self, Self::Instance(object) if object.borrow().class.implements(name))
    }
    pub fn is_callable(&self) -> bool {
        match self {
            Self::Native(_)
            | Self::Builtin(_)
            | Self::Function(_)
            | Self::CheckedFunction(_)
            | Self::Method(..)
            | Self::UnboundMethod(..)
            | Self::Class(_)
            | Self::BoundMethod(..)
            | Self::BoundEnumMethod(..)
            | Self::TagConstructor(..)
            | Self::IteratorNext(_) => true,
            Self::Instance(instance) => instance.borrow().class.is_callable(),
            Self::Foreign(value) => value.is_callable(),
            _ => false,
        }
    }
    /// A typed function value receives exactly this many positional
    /// arguments. Check known U signatures before exporting a bad callback,
    /// without evaluating a default, calling a host or materializing labels.
    pub(super) fn accepts_positional(&self, count: usize) -> bool {
        let accepts = |function: &Function, n| accepts_slots(&function.specs, n);
        match self {
            Self::Function(f) | Self::BoundMethod(_, f, _) => accepts(f, count),
            Self::UnboundMethod(owner, name) => owner.accepts(name, count),
            Self::BoundEnumMethod(receiver, f) => {
                accepts(f, count + usize::from(matches!(**receiver, Self::Tag(..))))
            }
            Self::CheckedFunction(f) => f.contract.params.len() == count,
            Self::Class(class) => class
                .lookup("init")
                .map_or(count == 0, |(f, _)| accepts(&f, count)),
            Self::Instance(object) => object
                .borrow()
                .class
                .lookup("call")
                .is_some_and(|(f, _)| accepts(&f, count)),
            Self::TagConstructor(_, variant, _, _) => match variant {
                VariantConstructor::Fields(items) => count == 0 && items.is_empty(),
                VariantConstructor::Tuple(items) => items.len() == count,
                VariantConstructor::Unit => false,
            },
            Self::IteratorNext(_) => count == 0,
            // Dynamic host signatures and builtins have their own binders.
            _ => true,
        }
    }
    pub(crate) fn truthy(&self) -> Result<bool, String> {
        Ok(match self {
            Self::Bool(value) => *value,
            Self::Int(value) => *value != 0,
            Self::Float(value) => *value != 0.,
            Self::Str(value) => !value.is_empty(),
            Self::Unit => false,
            Self::Foreign(value) => return value.truthy(),
            _ => true,
        })
    }
    pub(crate) fn kind(&self) -> String {
        match self {
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::Bool(_) => "bool",
            Self::Str(_) => "str",
            Self::Unit => "()",
            Self::Array(_) | Self::View(_) => "array",
            Self::Dict(_) => "dictionary",
            Self::Tuple(_) => "tuple",
            Self::Ellipsis => "ellipsis",
            Self::Slice { .. } => "slice",
            Self::Ref(_) => "reference",
            Self::Tag(_, _, _, Some(owner)) => &owner.name,
            Self::Instance(instance) => return instance.borrow().class.name.clone(),
            Self::Iterator(_) => "iterator",
            Self::Module(_) => "module",
            Self::Foreign(_) => "foreign value",
            Self::Class(_) | Self::Interface(_) | Self::Enum(_) => "type",
            _ => "function",
        }
        .to_owned()
    }
}

pub struct Binding {
    pub(crate) value: Value,
    pub(crate) constant: bool,
    // Only an explicit use binding without an interface can resolve a
    // dynamic host type. Assigning a host object to a variable cannot.
    pub(crate) dynamic_import: bool,
    pub(crate) annotation: Option<Hint>,
}
impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.value.fmt(f)
    }
}
pub(crate) type CellRef = Rc<RefCell<Binding>>;
#[derive(Clone)]
pub(crate) struct Env(pub Rc<RefCell<Scope>>);
// Only the private recursive name is weak. Normal captures remain strong.
// A nested escaping closure materializes the name as a strong lexical cell.
enum Recursive {
    Function(std::rc::Weak<Function>),
    Class(std::rc::Weak<Class>),
    Enum(std::rc::Weak<EnumType>),
    Variant(std::rc::Weak<EnumType>),
}
impl Recursive {
    fn cell(&self, name: &str) -> Option<CellRef> {
        let value = match self {
            Self::Function(function) => Value::Function(function.upgrade()?),
            Self::Class(class) => Value::Class(class.upgrade()?),
            Self::Enum(owner) => Value::Enum(owner.upgrade()?),
            Self::Variant(owner) => owner.upgrade()?.constructor(name)?,
        };
        Some(Rc::new(RefCell::new(Binding {
            value,
            constant: true,
            dynamic_import: false,
            annotation: None,
        })))
    }
}
pub(crate) struct Scope {
    prefix: Option<Box<prefix::Prefix>>,
    recursive: HashMap<String, Recursive>,
    pub parent: Option<Env>,
    // An untyped host wildcard supplies otherwise unresolved names. Keep
    // it below all lexical bindings (including the prelude), just as the
    // checker does. Allocate this table only in scopes that need it.
    pub wildcard: Option<Env>,
    pub bindings: HashMap<String, CellRef>,
    pub parameters: HashMap<String, Hint>,
}
impl Env {
    pub fn new(parent: Option<Env>) -> Self {
        Self(Rc::new(RefCell::new(Scope {
            prefix: None,
            recursive: HashMap::new(),
            parent,
            wildcard: None,
            bindings: HashMap::new(),
            parameters: HashMap::new(),
        })))
    }
    /// A row is disposable only if neither the scope nor any individual
    /// binding escaped (through a closure, reference, generator, etc.).
    /// get_mut also rejects weak references held by the cycle collector.
    pub(super) fn clear_row(&mut self) -> bool {
        let Some(scope) = Rc::get_mut(&mut self.0).map(RefCell::get_mut) else {
            return false;
        };
        if scope.wildcard.is_some() || !scope.recursive.is_empty() || !scope.parameters.is_empty() {
            return false;
        }
        for cell in scope.bindings.values_mut() {
            let Some(binding) = Rc::get_mut(cell).map(RefCell::get_mut) else {
                return false;
            };
            // Keep ordinary frame destruction for objects with callbacks,
            // aliases or other observable destruction order.
            if !matches!(
                binding.value,
                Value::Int(_)
                    | Value::Float(_)
                    | Value::Bool(_)
                    | Value::Str(_)
                    | Value::Unit
                    | Value::Ellipsis
            ) {
                return false;
            }
            binding.value = Value::Unit;
            binding.dynamic_import = false;
            binding.annotation = None;
        }
        // In particular, no untraced parent may survive a generator yield.
        scope.parent = None;
        true
    }
    pub fn recursive(&self, name: &str, value: &Value) {
        let definition = match value {
            Value::Function(function) => Recursive::Function(Rc::downgrade(function)),
            Value::Class(owner) => Recursive::Class(Rc::downgrade(owner)),
            Value::Enum(owner) => Recursive::Enum(Rc::downgrade(owner)),
            Value::Tag(_, _, _, Some(owner)) | Value::TagConstructor(_, _, _, owner) => {
                Recursive::Variant(Rc::downgrade(owner))
            }
            _ => unreachable!("recursive declaration"),
        };
        self.0
            .borrow_mut()
            .recursive
            .insert(name.into(), definition);
    }
    pub fn capture(&self, top_level: bool) -> Self {
        if top_level && let Some(prefix) = self.capture_top_level() {
            return prefix;
        }
        let mut bindings = HashMap::new();
        let mut wildcard: Option<Env> = None;
        let mut parameters = HashMap::new();
        let mut here = Some(self.clone());
        while let Some(env) = here {
            let scope = env.0.borrow();
            for (name, parameter) in &scope.parameters {
                parameters
                    .entry(name.clone())
                    .or_insert_with(|| parameter.clone());
            }
            for (name, recursive) in &scope.recursive {
                if let Some(cell) = recursive.cell(name) {
                    bindings.entry(name.clone()).or_insert(cell);
                }
            }
            if let Some(imports) = &scope.wildcard {
                let table = wildcard.get_or_insert_with(|| Env::new(None));
                let mut target = table.0.borrow_mut();
                for (name, binding) in &imports.0.borrow().bindings {
                    target
                        .bindings
                        .entry(name.clone())
                        .or_insert_with(|| binding.clone());
                }
            }
            for (name, binding) in &scope.bindings {
                bindings
                    .entry(name.clone())
                    .or_insert_with(|| binding.clone());
            }
            here = scope.parent.clone();
        }
        Self(Rc::new(RefCell::new(Scope {
            prefix: None,
            recursive: HashMap::new(),
            parent: None,
            wildcard,
            bindings,
            parameters,
        })))
    }
    pub fn parameter(&self, name: &str) -> Option<Hint> {
        let mut here = Some(self.clone());
        while let Some(env) = here {
            let scope = env.0.borrow();
            if let Some(hint) = scope.parameters.get(name) {
                return Some(hint.clone());
            }
            here = scope.parent.clone();
        }
        None
    }
    pub fn instantiate(&self, ty: &Type) -> Type {
        contract::substitute(ty.clone(), &|name| self.parameter(name).map(|p| p.ty))
    }
    pub fn binding(&self, name: &str) -> Option<CellRef> {
        let mut fallback = None;
        let mut first: Option<Env> = None;
        let mut here = Some(self.clone());
        while let Some(env) = here {
            let scope = env.0.borrow();
            if let Some(private) = scope.recursive.get(name) {
                return private.cell(name);
            }
            if first.is_none()
                && let Some(cache) = scope.memo()
                && let Some(hit) = cache.get(name)
            {
                return Some(hit);
            }
            if let Some(b) = scope.bindings.get(name) {
                // The only lexical ancestor outside a frozen segment chain
                // is the finished prelude. Local cells, private recursion
                // and dynamically imported fallbacks never enter the cache.
                if let Some(start) = first
                    && let Some(cache) = start.0.borrow().memo()
                {
                    cache.remember(name, b);
                }
                return Some(b.clone());
            }
            if first.is_none() && scope.memo().is_some() {
                first = Some(env.clone());
            }
            if let Some(imports) = &scope.wildcard
                && fallback.is_none()
            {
                fallback = imports.0.borrow().bindings.get(name).cloned();
            }
            here = scope.parent.clone();
        }
        fallback
    }
    pub fn get(&self, name: &str) -> Option<Value> {
        self.binding(name).map(|cell| cell.borrow().value.clone())
    }
    pub fn define(
        &self,
        name: &str,
        value: Value,
        constant: bool,
        annotation: Option<Hint>,
    ) -> Result<(), String> {
        self.alias(
            name,
            Rc::new(RefCell::new(Binding {
                value,
                constant,
                dynamic_import: false,
                annotation,
            })),
        )
    }
    pub fn alias(&self, name: &str, binding: CellRef) -> Result<(), String> {
        let mut scope = self.0.borrow_mut();
        match scope.bindings.entry(name.to_owned()) {
            std::collections::hash_map::Entry::Occupied(old) if Rc::ptr_eq(old.get(), &binding) => {
                Ok(())
            }
            std::collections::hash_map::Entry::Occupied(_) => {
                Err(format!("duplicate binding `{name}`"))
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(binding);
                if let Some(prefix::Prefix::Active(history)) = scope.prefix.as_deref_mut() {
                    history.added.push(name.to_owned());
                }
                Ok(())
            }
        }
    }
}

pub(super) fn accepts_slots(slots: &[u_syntax::ParameterSpec], mut left: usize) -> bool {
    use u_syntax::ParameterKind::*;
    for spec in slots {
        match spec.kind {
            PositionalOnly | PositionalOrNamed if left != 0 => left -= 1,
            VarPositional => left = 0,
            VarKeyword => {}
            _ if !spec.optional => return false,
            _ => {}
        }
    }
    left == 0
}

/// Owned, backend-neutral metadata for host callback introspection. Type
/// labels describe the U contract. Looking at a default never evaluates it.
pub struct CallableSignature {
    pub name: String,
    /// Each entry contains a parameter name, its type, and whether it has a default.
    pub params: Vec<(String, String, bool)>,
    /// Parallel binding modes. Variadic type labels apply per argument.
    pub specs: Vec<u_syntax::ParameterSpec>,
    pub return_type: Option<String>,
}

impl Value {
    pub fn callable_signature(&self) -> Option<CallableSignature> {
        let function = |f: &Function, skip| CallableSignature {
            name: f.name.clone(),
            specs: f.specs.iter().skip(skip).copied().collect(),
            params: f
                .params
                .iter()
                .enumerate()
                .skip(skip)
                .map(|(i, (name, ty))| {
                    let optional = f.defaults.get(i).is_some_and(Option::is_some);
                    (name.clone(), ty.to_string(), optional)
                })
                .collect(),
            return_type: f.result.as_ref().map(ToString::to_string),
        };
        match self {
            Self::Function(f) | Self::BoundMethod(_, f, _) => Some(function(f, 0)),
            Self::UnboundMethod(owner, name) => owner.signature(name, |f| function(f, 0)),
            Self::Method(receiver, name) => {
                dispatch::native_signature(contract::native_owner(receiver)?, name)
            }
            Self::IteratorNext(_) => Some(CallableSignature {
                name: "next".into(),
                params: Vec::new(),
                specs: Vec::new(),
                return_type: Some("Option<T>".into()),
            }),
            Self::BoundEnumMethod(value, f) => {
                Some(function(f, usize::from(matches!(**value, Self::Tag(..)))))
            }
            Self::Instance(instance) => {
                let class = &instance.try_borrow().ok()?.class;
                if !class.is_callable() {
                    return None;
                }
                let mut signature = function(&class.lookup("call")?.0, 0);
                signature.name.clone_from(&class.name);
                Some(signature)
            }
            Self::Class(class) => Some(CallableSignature {
                name: class.name.clone(),
                specs: class
                    .lookup("init")
                    .map_or_else(Vec::new, |(init, _)| init.specs.clone()),
                params: class
                    .lookup("init")
                    .map_or_else(Vec::new, |(init, _)| function(&init, 0).params),
                return_type: Some(class.name.clone()),
            }),
            Self::CheckedFunction(f) => Some(CallableSignature {
                specs: vec![
                    u_syntax::ParameterSpec {
                        kind: u_syntax::ParameterKind::PositionalOnly,
                        optional: false,
                    };
                    f.contract.params.len()
                ],
                name: f
                    .inner
                    .callable_signature()
                    .map_or_else(|| "<callable>".into(), |s| s.name),
                params: f
                    .contract
                    .params
                    .iter()
                    .map(|(name, ty)| (name.clone(), ty.to_string(), false))
                    .collect(),
                return_type: Some(f.contract.result.to_string()),
            }),
            _ => None,
        }
    }
}

/// A checked view keeps one target. Additional contracts are data, not
/// recursively callable wrappers. The public signature is always the last
/// projection. Earlier contracts run in reverse order for arguments and
/// in original order for results.
#[derive(Clone)]
pub struct CheckedFunction {
    pub(crate) inner: Value,
    pub(crate) contract: Rc<FunctionContract>,
    pub(crate) prior: Vec<Rc<FunctionContract>>,
}

pub(crate) struct FunctionContract {
    pub(crate) names: Names,
    pub(crate) params: Vec<(String, Type)>,
    pub(crate) result: Type,
}
pub struct Interface {
    pub(crate) name: String,
    pub(crate) type_params: Vec<String>,
    pub(crate) methods: Vec<u_syntax::InterfaceMethod>,
}
pub struct Function {
    pub(crate) leaf: std::cell::OnceCell<Option<Box<bytecode::Leaf>>>,
    pub(crate) specs: Vec<u_syntax::ParameterSpec>,
    /// One entry per parameter, evaluated lazily in a fresh invocation frame.
    pub(crate) defaults: Vec<Option<Box<Expr>>>,
    pub(crate) parameters: Vec<String>,
    pub(crate) name: String,
    pub(crate) params: Vec<(String, Type)>,
    pub(crate) result: Option<Type>,
    pub(crate) body: generator::Body,
    pub(crate) env: Env,
    pub(crate) source: Rc<Source>,
}
pub(crate) struct Field {
    pub name: String,
    pub value: Expr,
    pub constant: bool,
    pub annotation: Option<Type>,
}
pub struct Class {
    pub(crate) host_id: std::cell::OnceCell<usize>,
    pub(crate) name: String,
    pub(crate) parent: Option<Rc<Class>>,
    pub(crate) fields: Vec<Field>,
    pub(crate) methods: RefCell<HashMap<String, Rc<Function>>>,
    pub(crate) contracts: RefCell<Vec<Rc<Interface>>>,
    pub(crate) callable: Cell<bool>,
    pub(crate) source: Rc<Source>,
    pub(crate) env: Env,
    pub(crate) parameters: Vec<String>,
    pub(crate) defining_scope: std::rc::Weak<RefCell<Scope>>,
}
impl Class {
    pub(crate) fn derives_from(&self, expected: &Class) -> bool {
        self.lineage().any(|class| std::ptr::eq(class, expected))
    }
    fn lineage(&self) -> impl Iterator<Item = &Self> {
        std::iter::successors(Some(self), |owner| owner.parent.as_deref())
    }
    pub(crate) fn has_field(&self, name: &str) -> bool {
        self.lineage()
            .any(|owner| owner.fields.iter().any(|field| field.name == name))
    }
    pub(crate) fn lookup(self: &Rc<Self>, name: &str) -> Option<(Rc<Function>, Rc<Class>)> {
        let mut here = Some(self);
        while let Some(class) = here {
            if let Some(method) = class.methods.borrow().get(name) {
                return Some((method.clone(), class.clone()));
            }
            here = class.parent.as_ref();
        }
        None
    }
    pub(crate) fn conforms(&self, name: &str) -> bool {
        self.lineage().any(|class| class.name == name) || self.implements(name)
    }
    pub(crate) fn implements(&self, interface: &str) -> bool {
        self.lineage().any(|owner| {
            owner
                .contracts
                .borrow()
                .iter()
                .any(|decl| decl.name == interface)
        })
    }
    pub(crate) fn implements_declaration(&self, interface: *const Interface) -> bool {
        self.lineage().any(|owner| {
            owner
                .contracts
                .borrow()
                .iter()
                .any(|decl| Rc::as_ptr(decl) == interface)
        })
    }
    pub(crate) fn is_callable(&self) -> bool {
        self.lineage().any(|owner| owner.callable.get())
    }
}
pub(crate) type SpecializationObserver = fn(&Value) -> Result<(), String>;

pub struct Instance {
    pub(crate) parameters: HashMap<String, Hint>,
    pub(crate) class: Rc<Class>,
    pub(crate) fields: HashMap<String, CellRef>,
    /// A host may need to adjust protocols after the first concrete binding.
    /// A function pointer cannot root either the host or the instance.
    pub(crate) on_specialize: Option<SpecializationObserver>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scalar_still_costs_one_level_in_each_container_at_the_limit() {
        for populated in [false, true] {
            let items = populated
                .then_some(Value::Int(1))
                .into_iter()
                .collect::<Vec<_>>();
            let entries = items.iter().cloned().map(|v| (Key::I(0), v)).collect();
            for value in [
                Value::Array(Rc::new(RefCell::new(items.clone()))),
                Value::Dict(Rc::new(RefCell::new(entries))),
                Value::Tuple(items.clone()),
                Value::Tag("Item".into(), items.clone(), None, None),
            ] {
                assert!(value.check_depth_at(NESTING_LIMIT - 1).is_ok());
                assert_eq!(value.check_depth_at(NESTING_LIMIT).is_err(), populated);
                assert!(value.check_depth_at(NESTING_LIMIT + 1).is_err());
                let nested = Value::Tuple(vec![value]);
                assert_eq!(nested.check_depth_at(NESTING_LIMIT - 1).is_err(), populated);
            }
        }
    }

    #[test]
    fn copying_and_detaching_nested_rows_keep_scalar_bits_and_isolate_storage() {
        let bits = 0x7ff8_0000_0000_0151;
        let original = Rc::new(RefCell::new(vec![
            Value::Float(f64::from_bits(bits)),
            Value::Float(-0.0),
            Value::Int(i64::MIN),
            Value::Bool(false),
            Value::Unit,
        ]));
        let row = Value::Tuple(vec![Value::Array(original.clone())]);
        let mut detached = row.clone();
        detached.detach();
        let copied = copy(&row);
        original.borrow_mut().clear();
        for independent in [detached, copied] {
            let Value::Tuple(values) = independent else {
                panic!()
            };
            let Value::Array(items) = &values[0] else {
                panic!()
            };
            assert!(matches!(
                items.borrow().as_slice(),
                [Value::Float(nan),Value::Float(zero),Value::Int(i64::MIN),Value::Bool(false), Value::Unit]
                    if nan.to_bits() == bits && zero.to_bits() == (-0.0_f64).to_bits()
            ));
            items.borrow_mut().clear();
        }
    }
}
