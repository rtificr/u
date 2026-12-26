//! Functions embedded in inferred types carry their original call surface.
//! This is structural information, independent of a variable, syntax node,
//! receiver identity or runtime value. Explicit anonymous fn annotations
//! continue to describe a single positional projection.
use super::*;
use std::borrow::Cow;
use std::hash::{Hash, Hasher};

/// An inferred function leaf. A join is represented by separate alternatives
/// rather than by merging parameter types and losing their correlations.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCallable(pub(super) Binding);

impl Hash for StoredCallable {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let value = &self.0;
        value.ty.hash(state);
        value.unbound.hash(state);
        value.policy.hash(state);
        value.parameters.hash(state);
        value.dict_value.hash(state);
        value.variant.hash(state);
        for spec in &value.param_specs {
            (spec.kind as u8, spec.optional).hash(state);
        }
    }
}

impl StoredCallable {
    pub fn signature(&self) -> &Type {
        &self.0.ty
    }
    pub fn parameter_specs(&self) -> &[ParameterSpec] {
        &self.0.param_specs
    }
    pub fn type_parameters(&self) -> &[String] {
        &self.0.parameters
    }
    pub fn is_ordinary(&self) -> bool {
        self.0.policy == Policy::Ordinary
    }
    /// These callables expose their full parameter list, including keyword
    /// conventions, without needing to inspect a declaration or call site.
    pub fn has_explicit_parameters(&self) -> bool {
        matches!(self.0.policy, Policy::Ordinary | Policy::ArraySort)
    }

    pub(super) fn map_owners(&self, map: &impl Fn(&str) -> String) -> Self {
        let mut binding = self.0.clone();
        binding.ty = self.signature().map_owners(map);
        if let Some(ty) = &binding.dict_value {
            binding.dict_value = Some(Arc::new(ty.map_owners(map)));
        }
        if let Some((id, _)) = &mut binding.variant {
            *id = map(id);
        }
        Self(binding)
    }

    // A polymorphic function stored inside another generic instantiation
    // binds its own parameters, even if both declarations spell them T.
    pub(super) fn outer<'a>(
        &self,
        values: &'a HashMap<String, Type>,
    ) -> Cow<'a, HashMap<String, Type>> {
        let parameters = self.type_parameters();
        if parameters.iter().all(|name| !values.contains_key(name)) {
            return Cow::Borrowed(values);
        }
        // Exclude shadowed entries before cloning. A binder can hide a
        // large parent substitution at many otherwise small callable leaves.
        Cow::Owned(
            values
                .iter()
                .filter(|(name, _)| !parameters.contains(name))
                .map(|(name, ty)| (name.clone(), ty.clone()))
                .collect(),
        )
    }

    pub(super) fn same_convention(&self, other: &Self) -> bool {
        let (a, b) = (&self.0, &other.0);
        if a.policy != b.policy
            || a.unbound != b.unbound
            || a.parameters != b.parameters
            || a.param_specs != b.param_specs
            || a.dict_value != b.dict_value
        {
            return false;
        }
        let (Type::Function { params: left, .. }, Type::Function { params: right, .. }) =
            (&a.ty, &b.ty)
        else {
            return false;
        };
        left.len() == right.len()
            && left
                .iter()
                .zip(right)
                .enumerate()
                .all(|(i, ((x, _), (y, _)))| {
                    x == y
                        || a.policy.positional_only()
                        || matches!(
                            a.param_specs.get(i).copied().unwrap_or_default().kind,
                            ParameterKind::PositionalOnly
                                | ParameterKind::VarPositional
                                | ParameterKind::VarKeyword
                        )
                })
    }
}

impl Binding {
    // Rehydrate only the outermost function. Nested values retain their
    // own leaves until indexed, iterated, unpacked or returned.
    pub(super) fn from_storage(ty: Type) -> Self {
        match ty {
            Type::Callable(value) => Arc::unwrap_or_clone(value).0,
            Type::Union(items) if items.iter().any(|t| matches!(t, Type::Callable(_))) => {
                // The stored union already contains distinct alternatives.
                // Avoid rebuilding and deduplicating every prefix of it.
                let choices = items
                    .into_iter()
                    .map(Self::from_storage)
                    .collect::<Vec<_>>();
                let ty = choices
                    .iter()
                    .map(|choice| choice.ty.clone())
                    .fold(Type::Never, Type::join);
                let mut joined = Self::plain(ty);
                joined.call_choices = Some(choices.into());
                joined
            }
            ty => Self::plain(ty),
        }
    }

    pub(super) fn stored_type(&self) -> Type {
        self.clone().into_storage()
    }

    pub(super) fn into_storage(mut self) -> Type {
        if let Some(choices) = self.call_choices.take() {
            return choices
                .iter()
                .map(Self::stored_type)
                .fold(Type::Never, Type::join);
        }
        match self.ty {
            Type::Function { ref params, .. }
                if self.policy != Policy::Ordinary
                    || !self.parameters.is_empty()
                    || !self.param_specs.is_empty()
                    || self.variant.is_some()
                    || params.iter().any(|(name, _)| !name.is_empty()) =>
            {
                self.constant = true;
                Type::Callable(Arc::new(StoredCallable(self)))
            }
            Type::Union(items) if items.iter().any(|ty| matches!(ty, Type::Function { .. })) => {
                self.ty = Type::Never;
                items
                    .into_iter()
                    .map(|ty| Self { ty, ..self.clone() }.into_storage())
                    .fold(Type::Never, Type::join)
            }
            ty => ty,
        }
    }
}

impl Checker<'_> {
    pub(super) fn record_type(&mut self, span: &Span, binding: &Binding) {
        if self.bootstrap {
            return;
        }
        self.expr_types.push((span.clone(), binding.ty.public()));
        if binding.call_choices.is_some() || binding.ty.has_callable() {
            let ty = binding.stored_type();
            if ty.within_limits() {
                self.callable_types
                    .push((span.clone(), ty.map_owners(&|id| source_name(id).into())));
            }
        }
    }
}
impl Type {
    // Name the first convention difference when ordinary type rendering
    // would show the same argument and result types on both sides.
    pub(super) fn callable_difference(&self, other: &Self) -> Option<String> {
        use Type::*;
        match (self, other) {
            (Callable(a), Callable(b)) => {
                if a.0.policy != b.0.policy {
                    return Some("calling conventions differ".into());
                }
                if a.0.dict_value != b.0.dict_value {
                    return Some("dictionary lookup fallback contracts differ".into());
                }
                if !a.same_convention(b) {
                    return objects::signature_mismatch(&a.0, &b.0, true)
                        .or_else(|| Some("parameter defaults differ".into()));
                }
                a.signature().callable_difference(b.signature())
            }
            (Callable(_), Function { .. }) => Some(
                "a fixed positional function cannot preserve the inferred labels or defaults"
                    .into(),
            ),
            (Function { .. }, Callable(_)) => {
                Some("the stored function cannot satisfy this positional callback signature".into())
            }
            (Array(a), Array(b)) | (Iterator(a), Iterator(b)) | (Ref(a), Ref(b)) => {
                a.callable_difference(b)
            }
            (Dict(_, a), Dict(_, b)) => a.callable_difference(b),
            (Tuple(a), Tuple(b)) | (Applied(_, a), Applied(_, b)) | (Union(a), Union(b)) => {
                a.iter().zip(b).find_map(|(x, y)| x.callable_difference(y))
            }
            (
                Function {
                    params: a,
                    result: ar,
                },
                Function {
                    params: b,
                    result: br,
                },
            ) => a
                .iter()
                .zip(b)
                .find_map(|((_, x), (_, y))| x.callable_difference(y))
                .or_else(|| ar.callable_difference(br)),
            _ => None,
        }
    }
}
