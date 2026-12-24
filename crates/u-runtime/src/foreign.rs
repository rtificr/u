//! Runtime-neutral boundary for host objects. Hooks fail explicitly by
//! default, so a backend implementing just calls (e.g. C) need not emulate
//! a language object. Never retain a mutable interpreter borrow across a hook.

use crate::Value;
use indexmap::IndexMap;
use std::{
    any::Any,
    rc::{Rc, Weak},
};
pub use u_syntax::{BinaryOp, ParameterKind, UnaryOp};

/// A manager that entered successfully must exit even if converting its
/// bound value failed. An entry error instead means no exit is pending.
pub enum ContextEntry {
    Entered(Value),
    BindingError(String),
}

/// Fully evaluated call arguments, retaining insertion order for keywords.
#[derive(Clone, Default)]
pub struct CallArgs {
    pub positional: Vec<Value>,
    pub named: IndexMap<String, Value>,
}

impl CallArgs {
    pub fn is_empty(&self) -> bool {
        self.positional.is_empty() && self.named.is_empty()
    }
    pub fn require_positional(self) -> Result<Vec<Value>, String> {
        if self.named.is_empty() {
            Ok(self.positional)
        } else {
            Err("named arguments are not supported by this foreign function".into())
        }
    }
    pub fn positional(values: impl Into<Vec<Value>>) -> Self {
        Self {
            positional: values.into(),
            named: IndexMap::new(),
        }
    }
}

pub(crate) trait CallbackHost {
    fn invoke(&self, callable: Value, args: CallArgs) -> Result<Value, String>;
    fn advance(&self, iterator: &Value) -> Result<Option<Value>, String>;
    fn on_drop(&self, callback: fn());
    fn get_member(&self, value: Value, name: &str) -> Result<Value, String>;
    fn set_member(&self, value: Value, name: &str, replacement: Value) -> Result<(), String>;
}

/// An owner-thread callback may outlive the foreign call that received it,
/// but never extends the lifetime of the interpreter or its module cache.
#[derive(Clone)]
pub struct CallbackContext(pub(crate) Weak<dyn CallbackHost>);

impl CallbackContext {
    /// Identity for host-side wrapper caches, without extending either lifetime.
    pub fn is_same_interpreter(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
    pub fn is_alive(&self) -> bool {
        self.0.strong_count() != 0
    }
    /// Register an owner-thread finalizer. The callback is deduplicated
    /// within this interpreter and runs once as its context expires.
    pub fn on_drop(&self, callback: fn()) {
        if let Some(host) = self.0.upgrade() {
            host.on_drop(callback)
        } else {
            callback()
        }
    }
    pub fn get_member(&self, value: Value, name: &str) -> Result<Value, String> {
        self.0
            .upgrade()
            .ok_or("U callback's interpreter has expired")?
            .get_member(value, name)
    }
    pub fn set_member(&self, value: Value, name: &str, replacement: Value) -> Result<(), String> {
        self.0
            .upgrade()
            .ok_or("U callback's interpreter has expired")?
            .set_member(value, name, replacement)
    }
    pub fn call_value(&self, callable: Value, args: CallArgs) -> Result<Value, String> {
        self.0
            .upgrade()
            .ok_or("U callback's interpreter has expired")?
            .invoke(callable, args)
    }
    /// Pull through U's normal loop protocol, preserving Some(()) vs None.
    pub fn advance(&self, iterator: &Value) -> Result<Option<Value>, String> {
        self.0
            .upgrade()
            .ok_or("U callback's interpreter has expired")?
            .advance(iterator)
    }
}

/// A boundary for preserving original host exceptions while U evaluates one
/// protected region. The scope must restore its predecessor on drop, even if
/// no error escapes. Creating it must not eagerly initialize the backend.
pub trait ExceptionScope {
    /// Detach a matching exception on failure, or clear transient state on success.
    fn finish(self: Box<Self>, diagnostic: Option<&str>) -> Option<Value>;
}

pub trait ExceptionHandler {
    /// Identify the end-of-input signal raised by a zero-argument supplier.
    /// Do not perform user-visible lookups on the exception.
    fn is_iteration_end(&self, _exception: &Value) -> bool {
        false
    }
    /// Reset unconsumed status at the boundary between two top-level runs.
    fn begin_execution(&self) {}
    fn enter(&self) -> Box<dyn ExceptionScope>;
    /// Run the handler or an exceptional cleanup exactly once with the
    /// host's current exception set, restoring the previous state on exit.
    fn handling(&self, _exception: &Value, run: Box<dyn FnOnce() + '_>) {
        run()
    }
    /// Validate the selector and test an exception. Native U failures arrive
    /// as strings and can be caught by an unqualified handler.
    fn matches(&self, exception: &Value, selector: &Value) -> Result<bool, String>;
    /// Raise a host exception class or object, returning the rendered diagnostic.
    fn raise(&self, exception: &Value) -> Result<String, String>;
    /// Propagate an original, previously captured exception without reformatting.
    fn restore(&self, exception: &Value, diagnostic: &str);
}

/// A nominal type in a foreign runtime. Tokens must not retain the owning
/// interpreter or run user code during lookup, equivalence or validation.
pub trait ForeignType: Any {
    fn as_any(&self) -> &dyn Any;
    fn same(&self, other: &dyn ForeignType) -> bool;
    /// A mismatch is distinct from an unavailable or invalid declaration.
    fn accepts(&self, value: &Value) -> Result<bool, String>;
}

/// Container storage requested at a native U by-value boundary. A backend
/// must inspect the real host storage rather than invoking iteration hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerKind {
    Array,
    Tuple,
    Dict,
}

#[derive(Debug)]
pub enum SnapshotError {
    /// The object is not an exact instance of the requested container.
    Unsupported,
    /// Exact storage, but a safe native snapshot is unavailable.
    Rejected(&'static str),
    /// A host error. Preserve its diagnostic for exception recovery.
    Host(String),
}

pub trait ForeignValue: Any {
    fn as_any(&self) -> &dyn Any;
    /// True only for two wrappers of the very same live host object.
    /// This identity check must never invoke comparison or other user code.
    fn identical(&self, _other: &dyn ForeignValue) -> bool {
        false
    }
    /// A diagnostic name from actual host type metadata. Do not invoke
    /// user-defined display, attribute lookup or conversion hooks.
    fn type_name(&self) -> Option<String> {
        None
    }
    /// Resolve a type path relative to an imported binding. An empty path
    /// denotes the imported class itself. Unsupported backends opt out.
    fn nominal_type(&self, _path: &[&str]) -> Option<Rc<dyn ForeignType>> {
        None
    }
    fn get_member(&self, name: &str) -> Result<Value, String>;
    fn set_member(&self, name: &str, value: Value) -> Result<(), String>;
    fn call(&self, args: CallArgs) -> Result<Value, String>;
    fn display(&self) -> String;
    /// Host-specific field formatting can preserve the object's own display
    /// protocol and propagate its errors instead of substituting debug text.
    fn format(&self, spec: &str) -> Result<String, String> {
        if spec.is_empty() {
            Ok(self.display())
        } else {
            Err("foreign value does not support format specifications".into())
        }
    }

    /// Backends with dynamic type information can reject non-callable data
    /// when it crosses a function annotation, before invocation.
    fn is_callable(&self) -> bool {
        true
    }

    /// Recover a checked U function behind an exact bridge wrapper owned by
    /// this interpreter. Used only at a concrete function annotation, never
    /// when retaining a dynamic host value. Do not run host code to probe it.
    fn checked_callback(&self, _context: &CallbackContext) -> Option<Rc<crate::CheckedFunction>> {
        None
    }

    fn call_with_context(
        &self,
        args: CallArgs,
        _context: &CallbackContext,
    ) -> Result<Value, String> {
        self.call(args)
    }
    fn set_member_with_context(
        &self,
        name: &str,
        value: Value,
        _context: &CallbackContext,
    ) -> Result<(), String> {
        self.set_member(name, value)
    }
    fn get_item(&self, _index: Value) -> Result<Value, String> {
        Err("foreign value does not support indexing".into())
    }
    /// An index may contain a U callback, including inside a tuple.
    fn get_item_with_context(
        &self,
        index: Value,
        _context: &CallbackContext,
    ) -> Result<Value, String> {
        self.get_item(index)
    }
    /// A member or item used to reach a writable location may need to
    /// retain host storage even when ordinary reads copy the value.
    fn member_receiver(&self, name: &str, _context: &CallbackContext) -> Result<Value, String> {
        self.get_member(name)
    }
    fn item_receiver(&self, index: Value, context: &CallbackContext) -> Result<Value, String> {
        self.get_item_with_context(index, context)
    }
    fn set_item(&self, _index: Value, _value: Value) -> Result<(), String> {
        Err("foreign value does not support item assignment".into())
    }
    fn set_item_with_context(
        &self,
        index: Value,
        value: Value,
        _context: &CallbackContext,
    ) -> Result<(), String> {
        self.set_item(index, value)
    }
    /// Integer indexing may invoke the host's index protocol. Use only
    /// when an actual index is required, after releasing storage borrows.
    fn as_index(&self) -> Result<i64, String> {
        Err("foreign value does not support integer indexing".into())
    }

    /// Expose the native payload of an actual scalar subtype at an explicit
    /// primitive boundary. Do not invoke arbitrary conversion protocols.
    fn primitive(&self) -> Option<Value> {
        None
    }

    /// Take a bounded, detached snapshot for a concrete container contract.
    /// Duplicated mutable rows become independent U values. Reject cycles and
    /// unsupported keys, leaving the original host graph unchanged.
    fn container_snapshot(
        &self,
        _kind: ContainerKind,
        _context: &CallbackContext,
    ) -> Result<Value, SnapshotError> {
        Err(SnapshotError::Unsupported)
    }

    /// Return a scalar membership result using this object's host protocol.
    fn contains(&self, _needle: Value) -> Result<bool, String> {
        Err("host object does not support membership tests".into())
    }
    fn contains_with_context(
        &self,
        needle: Value,
        _context: &CallbackContext,
    ) -> Result<bool, String> {
        self.contains(needle)
    }
    fn truthy(&self) -> Result<bool, String> {
        Ok(true)
    }
    /// Explicit conversions may invoke user-defined protocols. These are
    /// separate from annotation checks and lossless integer indexing.
    fn explicit_int(&self, _base: Option<i64>) -> Result<i64, String> {
        Err("foreign value does not support int conversion".into())
    }
    fn explicit_float(&self) -> Result<f64, String> {
        Err("foreign value does not support float conversion".into())
    }
    fn explicit_str(&self) -> Result<String, String> {
        Ok(self.display())
    }
    fn absolute(&self) -> Result<Value, String> {
        Err("foreign value does not support abs".into())
    }
    fn unary(&self, _op: UnaryOp) -> Result<Value, String> {
        Err("foreign value does not support this unary operator".into())
    }
    /// When reverse is true, the argument was the left operand in U.
    fn binary(&self, _op: BinaryOp, _other: Value, _reverse: bool) -> Result<Value, String> {
        Err("foreign value does not support this binary operator".into())
    }
    /// The other operand may contain callbacks owned by this U session.
    fn binary_with_context(
        &self,
        op: BinaryOp,
        other: Value,
        reverse: bool,
        _context: &CallbackContext,
    ) -> Result<Value, String> {
        self.binary(op, other, reverse)
    }
    /// Exported attribute names for wildcard imports. Backends without
    /// module metadata report an error instead of inventing names.
    fn export_names(&self) -> Result<Vec<String>, String> {
        Err("foreign module does not support wildcard imports".into())
    }
    fn iter(&self) -> Result<Rc<dyn ForeignValue>, String> {
        Err("foreign value is not iterable".into())
    }
    /// Check the iterator protocol without opening or advancing the source.
    /// Backends without slot information can defer rejection to `next`.
    fn is_iterator(&self) -> bool {
        true
    }
    fn next(&self) -> Result<Option<Value>, String> {
        Err("foreign value is not an iterator".into())
    }
    /// Enter a managed context. A successful entry is paired with one exit,
    /// including when a return or loop transfer unwinds the body.
    fn enter_context(&self) -> Result<Value, String> {
        Err("foreign value is not a context manager".into())
    }
    /// Recover handles belonging to the current interpreter in an `as`
    /// binding. A host with no separate conversion step can use the default.
    fn enter_context_for_block(
        &self,
        _binding: Option<&CallbackContext>,
    ) -> Result<ContextEntry, String> {
        self.enter_context().map(ContextEntry::Entered)
    }
    /// Only a true return on the error path suppresses the body diagnostic.
    fn exit_context(&self, _error: Option<&str>) -> Result<bool, String> {
        Err("foreign value is not a context manager".into())
    }
    /// Materialize string-keyed mapping entries in host iteration order.
    fn keyword_items(&self) -> Result<Vec<(String, Value)>, String> {
        Err("keyword expansion requires a string-keyed mapping".into())
    }
    fn length(&self) -> Result<usize, String> {
        Err("foreign value does not have a length".into())
    }
}
