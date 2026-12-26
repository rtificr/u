//! Transfer checked expression types from the project graph to storage and
//! foreign calls. Explicit annotations use lexical identities. Inferred U
//! nominal names are display names, so these never replace those identities.
use super::*;

/// A checked graph is immutable between installations. A call normally
/// consults the same file several times. Reuse its table index and compare
/// the literal path before falling back to full Path hashing and equality.
/// Replacing the graph replaces this hint along with all its entries.
pub(super) struct Sites<T> {
    files: IndexMap<PathBuf, HashMap<Span, T>>,
    recent: Cell<usize>,
}

impl<T> Default for Sites<T> {
    fn default() -> Self {
        Self {
            files: IndexMap::new(),
            recent: Cell::new(0),
        }
    }
}

impl<T> FromIterator<(PathBuf, HashMap<Span, T>)> for Sites<T> {
    fn from_iter<I: IntoIterator<Item = (PathBuf, HashMap<Span, T>)>>(iter: I) -> Self {
        Self {
            files: iter.into_iter().collect(),
            recent: Cell::new(0),
        }
    }
}

impl<T> Sites<T> {
    #[inline]
    pub(super) fn get(&self, source: &Source, span: &Span) -> Option<&T> {
        if let Some((path, sites)) = self.files.get_index(self.recent.get())
            && path.as_os_str() == source.path.as_os_str()
        {
            return sites.get(span);
        }
        let (index, _, sites) = self.files.get_full(&source.path)?;
        self.recent.set(index);
        sites.get(span)
    }
}

fn concrete(ty: &Type, foreign: bool) -> bool {
    match ty {
        Type::Int | Type::Float | Type::Bool | Type::Str | Type::Unit | Type::Any => true,
        Type::Array(item) => concrete(item, foreign),
        Type::Dict(k, v) => concrete(k, foreign) && concrete(v, foreign),
        Type::Tuple(items) | Type::Union(items) => items.iter().all(|item| concrete(item, foreign)),
        // A returned function value carries a U signature. Iterator results
        // likewise expose a typed cursor, validated one item at a time.
        Type::Function { .. } | Type::Iterator(_) | Type::Ref(_) => foreign,
        _ => false,
    }
}

// The unchecked embedding API has no project graph. Preserve observable
// widening for homogeneously floating-point initializers in that mode.
fn float_storage(value: &Value) -> Option<Type> {
    match value {
        Value::Float(_) => Some(Type::Float),
        Value::Array(a) => {
            let items = a.borrow();
            (!items.is_empty() && items.iter().all(|v| matches!(v, Value::Float(_))))
                .then(|| Type::Array(Box::new(Type::Float)))
        }
        Value::Dict(d) => {
            let items = d.borrow();
            (!items.is_empty() && items.values().all(|v| matches!(v, Value::Float(_))))
                .then(|| Type::Dict(Box::new(Type::Any), Box::new(Type::Float)))
        }
        _ => None,
    }
}

fn storage_hint(ty: Option<&Type>, value: &Value) -> Option<Hint> {
    match ty {
        Some(Type::Any) => None,
        Some(ty) if concrete(ty, false) => Some(Names::default().hint(ty)),
        Some(_) => None,
        None => Some(Names::default().hint(&float_storage(value)?)),
    }
}

struct SlotType {
    revision: Rc<()>,
    span: Span,
    checked: Option<Type>,
}

/// Repeated rows in one lexical loop consult the same source locations.
/// Cache only source metadata. Dynamic hints still depend on each value,
/// and a reentrant host can replace the checker's results between calls.
#[derive(Default)]
pub(super) struct RowTypes(Vec<SlotType>);

impl RowTypes {
    pub(super) fn hint(
        &mut self,
        session: &Session,
        source: &Source,
        span: &Span,
        index: usize,
        value: &Value,
    ) -> Option<Hint> {
        let revision = &session.config.borrow().inferred_revision;
        if let Some(slot) = self.0.get(index)
            && slot.span == *span
            && Rc::ptr_eq(revision, &slot.revision)
        {
            return storage_hint(slot.checked.as_ref(), value);
        }
        // The index counts non-discarded bindings in pattern order.
        self.0.truncate(index);
        let checked = session.inferred(source, span);
        let hint = storage_hint(checked.as_ref(), value);
        self.0.push(SlotType {
            revision: revision.clone(),
            span: span.clone(),
            checked,
        });
        hint
    }
}

impl Session {
    pub(super) fn inferred(&self, s: &Source, span: &Span) -> Option<Type> {
        self.config.borrow().inferred.get(s, span).cloned()
    }

    // Carry the callback's inferred inputs into both argument checks and
    // later writes to parameter cells. Nominal display names alone cannot
    // identify lexical classes, so their enclosing contract stays in charge.
    pub(super) fn inferred_parameter(&self, source: &Source, span: &Span) -> Option<Type> {
        self.inferred(source, span).filter(|ty| concrete(ty, false))
    }

    pub(super) fn initializer_type(&self, s: &Source, expr: &Expr, value: &Value) -> Option<Hint> {
        self.binding_type(s, &expr.span, value)
    }

    pub(super) fn binding_type(&self, s: &Source, span: &Span, value: &Value) -> Option<Hint> {
        storage_hint(self.inferred(s, span).as_ref(), value)
    }

    /// A literal, slice or computed collection can be used directly as a
    /// receiver. Attach the same checked storage contract a binding would
    /// carry, without replacing an existing allocation or an explicit type.
    pub(super) fn check_collection_receiver(
        &self,
        s: &Source,
        expr: &Expr,
        receiver: &Value,
    ) -> Outcome<()> {
        if self.types.untyped_collection(receiver)
            && let Some(ty @ (Type::Array(_) | Type::Dict(..))) = self.inferred(s, &expr.span)
            && concrete(&ty, false)
        {
            let hint = Hint {
                ty,
                names: Names::default(),
            };
            s.at(&expr.span, self.reference_value(&hint, receiver.clone()))?;
        }
        Ok(())
    }

    pub(super) fn foreign_argument(
        &self,
        signature: Option<&Type>,
        arg: Option<&u_syntax::CallArg>,
        span: &Span,
        index: usize,
        value: Value,
        s: &Source,
    ) -> Outcome<Value> {
        let arguments = self.config.borrow().arguments.clone();
        if let Some(ty) = arguments.get(s, arg.map_or(span, |arg| &arg.span)) {
            return s.at(span, self.coerce(ty, value));
        }
        let Some(Type::Function { params, .. }) = signature else {
            return Ok(value);
        };
        let param = match arg.and_then(|arg| arg.name.as_ref()) {
            Some(label) => params.iter().find(|(name, _)| name == label),
            None => params.get(index),
        };
        match param {
            Some((_, ty)) => s.at(span, self.coerce(ty, value)),
            None => Ok(value),
        }
    }

    pub(super) fn foreign_member(&self, s: &Source, span: &Span, value: Value) -> Outcome<Value> {
        let types = self.config.borrow().inferred.clone();
        match types.get(s, span) {
            // Methods use the backend's actual argument convention, including
            // defaults, keyword-only parameters and variadics. A function
            // wrapper would erase these details on a direct call.
            Some(ty @ Type::Function { .. }) => {
                if value.is_callable() {
                    Ok(value)
                } else {
                    Err(s.error(span, format!("expected {ty}, found {}", value.kind())))
                }
            }
            Some(ty) if concrete(ty, true) => s.at(span, self.coerce(ty, value)),
            _ => Ok(value),
        }
    }

    pub(super) fn foreign_result(&self, s: &Source, span: &Span, value: Value) -> Outcome<Value> {
        let types = self.config.borrow().inferred.clone();
        match types.get(s, span) {
            Some(ty) if concrete(ty, true) => s.at(span, self.coerce(ty, value)),
            _ => Ok(value),
        }
    }

    pub(super) fn foreign_place(&self, s: &Source, span: &Span, target: Place) -> Place {
        match self.inferred(s, span) {
            Some(ty) if ty != Type::Any && concrete(&ty, true) => {
                Place::Checked(Box::new(place::CheckedPlace {
                    target,
                    hint: Names::default().hint(&ty),
                }))
            }
            _ => target,
        }
    }
}
