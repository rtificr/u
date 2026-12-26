//! Structural compatibility, inheritance and per-call type inference.
use super::*;

/// Limit lookup even when an editor supplies a partially recovered hierarchy.
pub(super) fn lineage<'s>(
    shapes: &'s HashMap<String, Arc<Shape>>,
    mut id: Option<&'s str>,
) -> impl Iterator<Item = (&'s str, &'s Shape)> {
    std::iter::from_fn(move || {
        let name = id?;
        let shape = shapes.get(name)?;
        id = shape.parent.as_deref();
        Some((name, shape.as_ref()))
    })
    .take(shapes.len())
}

impl Checker<'_> {
    pub(super) fn opaque_host(&self, ty: &Type) -> bool {
        matches!(ty, Type::Named(id) if self.shapes.get(id).is_some_and(|s| s.kind == Kind::OpaqueHost))
    }

    pub(super) fn foreign_instance(&self, ty: &Type) -> bool {
        ty.owner()
            .and_then(|id| self.shapes.get(id))
            .is_some_and(|shape| shape.foreign)
    }
    /// Check each possible callable with its own parameter kinds before
    /// joining projected positional signatures. Generic substitutions are
    /// local to the alternative that introduced the type parameters.
    pub(super) fn project_callback(&self, expected: &Type, value: &Binding) -> Option<Binding> {
        let Type::Function { params, .. } = expected else {
            return None;
        };
        if let Some(choices) = &value.call_choices {
            let mut joined = Binding::new(Type::Never);
            for choice in choices.iter() {
                let projected = self.project_callback(expected, choice)?;
                if projected.policy == Policy::Fields {
                    return None;
                }
                joined.ty = joined.ty.join(projected.ty);
            }
            return Some(joined);
        }
        let mut projected = self
            .callable(&value.ty)
            .unwrap_or_else(|| value.clone())
            .for_callback(self, params)?;
        if !projected.parameters.is_empty() {
            let mut substitutions = HashMap::new();
            self.infer(
                &projected.ty,
                expected,
                &projected.parameters,
                &mut substitutions,
            );
            // A callback used only for its inferred result (e.g. an iterator
            // producer) has no context to bind output-only type parameters.
            // Match direct calls instead of leaking a private type variable.
            for name in &projected.parameters {
                substitutions.entry(name.clone()).or_insert(Type::Any);
            }
            projected.ty = projected.ty.substitute(&substitutions);
            projected.parameters.clear();
        }
        Some(projected)
    }

    pub(super) fn ascribe(&mut self, ty: Type, binding: Binding, span: &Span) -> Binding {
        let mut declared = Binding::new(ty);
        if matches!(declared.ty, Type::Function { .. }) {
            let Some(actual) = self.project_callback(&declared.ty, &binding) else {
                self.error(
                    span,
                    "function cannot satisfy this positional callback signature",
                );
                return declared;
            };
            self.require(&declared.ty, &actual.ty, span);
            if actual.policy == Policy::Fields {
                self.error(
                    span,
                    "a named-field constructor cannot satisfy a positional function type",
                );
            }
            if actual.policy == Policy::NativeC
                && let (Type::Function { params, .. }, Type::Function { params: abi, .. }) =
                    (&mut declared.ty, &actual.ty)
            {
                // A dynamic annotation must not replace a known ABI slot
                // with any. This also keeps exact calls through aliases valid.
                for ((_, annotated), (_, slot)) in params.iter_mut().zip(abi) {
                    if *annotated == Type::Any {
                        *annotated = slot.clone();
                    }
                }
            }
            declared.policy = actual.policy;
        } else {
            self.require(&declared.ty, &binding.ty, span);
        }
        declared
    }
    /// Integer positions may be supplied by a host scalar with a lossless
    /// index protocol. Ordinary int variables and parameters remain strict.
    pub(super) fn require_index(&mut self, actual: &Type, span: &Span) {
        match actual {
            Type::Union(types) => {
                for ty in types {
                    self.require_index(ty, span);
                }
            }
            _ if self.foreign_instance(actual) => {}
            _ => self.require(&Type::Int, actual, span),
        }
    }

    pub(super) fn require(&mut self, expected: &Type, actual: &Type, span: &Span) {
        if !self.assignable(expected, actual) {
            let (wanted, found) = expected.distinguish(actual);
            let message = if wanted == found && expected.has_callable() {
                let reason = expected
                    .callable_difference(actual)
                    .unwrap_or_else(|| "parameter kinds or defaults differ".into());
                format!("incompatible callable in {wanted}: {reason}")
            } else {
                format!("expected type {wanted}, found type {found}")
            };
            self.error(span, message);
        }
    }
    pub(super) fn assignable(&self, expected: &Type, actual: &Type) -> bool {
        self.compatible(expected, actual, 0)
    }

    /// Project each possible update row as an exact two-name unpack. The
    /// runtime checks lengths for non-tuples, just as it does in a for loop.
    pub(super) fn update_pair(&self, row: Type) -> Result<Type, &'static str> {
        const PAIR: &str = "dict.update expects iterable key-value pairs";
        let fields = match row {
            Type::Tuple(items) if items.len() == 2 => items,
            Type::Tuple(_) => return Err(PAIR),
            Type::Union(rows) => {
                return rows.into_iter().try_fold(Type::Never, |pairs, row| {
                    Ok(pairs.join(self.update_pair(row)?))
                });
            }
            Type::Any | Type::Never => return Ok(row),
            _ => {
                let item = self.iteration_type(&row).ok_or(PAIR)?;
                vec![item.clone(), item]
            }
        };
        if !fields[0].is_key() {
            return Err("dictionary keys must be int, bool, or str");
        }
        Ok(Type::Tuple(fields))
    }
    fn compatible(&self, expected: &Type, actual: &Type, depth: usize) -> bool {
        if expected == actual || matches!(actual, Type::Any | Type::Never) || *expected == Type::Any
        {
            return true;
        }
        if depth >= 64 {
            return false;
        }
        let check = |target: &Type, value: &Type| self.compatible(target, value, depth + 1);
        let invariant = |a: &Type, b: &Type| check(a, b) && check(b, a);
        match (expected, actual) {
            (_, Type::Union(items)) => items.iter().all(|ty| check(expected, ty)),
            (Type::Union(items), _) => items.iter().any(|ty| check(ty, actual)),
            (Type::Float, Type::Int) => true,
            (Type::Callable(target), Type::Callable(value)) => {
                target.same_convention(value) && check(target.signature(), value.signature())
            }
            (Type::Callable(_), _) => self
                .callable(actual)
                .is_some_and(|value| check(expected, &value.into_storage())),
            // Anonymous fn annotations expose just one positional arity.
            // Retain declaration kinds until this projection has succeeded.
            (Type::Function { .. }, Type::Callable(value)) => self
                .project_callback(expected, &value.0)
                .is_some_and(|projected| {
                    projected.policy != Policy::Fields && check(expected, &projected.ty)
                }),
            // Two undeclared paths can refer to aliases or related classes.
            // The host resolves the actual nominal contract at the boundary.
            _ if self.opaque_host(expected) && self.opaque_host(actual) => true,
            (Type::Tuple(a), Type::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| check(a, b))
            }
            (Type::Ref(a), Type::Ref(b)) => invariant(a, b),
            (Type::Array(a), Type::Array(b)) | (Type::Iterator(a), Type::Iterator(b)) => {
                check(a, b)
            }
            (Type::Dict(ak, av), Type::Dict(bk, bv)) => invariant(ak, bk) && check(av, bv),
            (
                Type::Function {
                    params: a,
                    result: ar,
                },
                Type::Function {
                    params: b,
                    result: br,
                },
            ) => {
                a.len() == b.len()
                    && a.iter().zip(b).all(|((_, a), (_, b))| check(b, a))
                    && check(ar, br)
            }
            (Type::Function { .. }, _) => self
                .callable(actual)
                .is_some_and(|b| check(expected, &b.ty)),
            (Type::Applied(a, x), Type::Applied(b, y)) if a == b => {
                let is_enum = self.shapes.get(a).is_some_and(|s| s.kind == Kind::Enum);
                x.len() == y.len()
                    && x.iter().zip(y).all(|(x, y)| {
                        if is_enum {
                            check(x, y)
                        } else {
                            invariant(x, y)
                        }
                    })
            }
            (Type::Named(a), Type::Applied(b, _)) | (Type::Applied(a, _), Type::Named(b))
                if a == b =>
            {
                true
            }
            (Type::Named(_) | Type::Applied(..) | Type::Iterator(_), _) => {
                let Some(id) = expected.owner() else {
                    return false;
                };
                if let Some(given) = self.implementation(actual, id) {
                    let args = expected.args();
                    args.len() == given.len() && args.iter().zip(&given).all(|(a, b)| check(a, b))
                } else {
                    matches!(expected, Type::Named(_))
                        && self.lineage(actual).skip(1).any(|(name, _)| name == id)
                }
            }
            _ => false,
        }
    }

    pub(super) fn lineage<'s>(
        &'s self,
        ty: &'s Type,
    ) -> impl Iterator<Item = (&'s str, &'s Shape)> {
        lineage(&self.shapes, ty.owner())
    }

    pub(super) fn implementation(&self, ty: &Type, interface: &str) -> Option<Vec<Type>> {
        self.lineage(ty).find_map(|(owner, shape)| {
            let args = shape.implementations.get(interface)?;
            let subst = shape.subst(if Some(owner) == ty.owner() {
                ty
            } else {
                &Type::Any
            });
            Some(args.iter().map(|t| t.substitute(&subst)).collect())
        })
    }
    pub(super) fn class_member(&self, ty: &Type, name: &str) -> Option<Binding> {
        self.lineage(ty).find_map(|(owner, shape)| {
            let member = shape.fields.get(name).or_else(|| shape.methods.get(name))?;
            let mut bound = member.instantiate(&shape.subst(if Some(owner) == ty.owner() {
                ty
            } else {
                &Type::Any
            }));
            if bound.policy == Policy::DictGet
                && let Type::Dict(_, value) = ty
            {
                bound.dict_value = Some(Arc::from(value.clone()));
            } else if bound.policy == Policy::ArraySort
                && let Type::Array(item) = ty
            {
                bound.sort_keywords(*item.clone());
            }
            Some(bound)
        })
    }
    pub(super) fn callable(&self, ty: &Type) -> Option<Binding> {
        if let Type::Object(id) = ty {
            let shape = self.shapes.get(id)?;
            if shape.kind != Kind::Class || shape.intrinsic {
                return None;
            }
            let instance = self.instance(id);
            let init = self.class_member(&instance, "init");
            let mut parameters = shape.generics.clone();
            let mut specs = Vec::new();
            if let Some(init) = &init {
                parameters.extend(init.parameters.clone());
                specs = init.param_specs.clone();
            }
            let params = match init.map(|b| b.ty) {
                Some(Type::Function { params, .. }) => params,
                _ => Vec::new(),
            };
            let mut constructor =
                Binding::function(params, instance, &parameters, Policy::Ordinary);
            constructor.param_specs = specs;
            return Some(constructor);
        }
        self.lineage(ty).find_map(|(owner, shape)| {
            shape.callable.as_ref().map(|f| {
                f.instantiate(&shape.subst(if Some(owner) == ty.owner() {
                    ty
                } else {
                    &Type::Any
                }))
            })
        })
    }

    // The same non-callback-first rule applies to a grouped argument
    // such as (identity, 4) passed to a (fn(A) -> B, A) parameter.
    fn infer_fields(
        &self,
        fields: &[Type],
        actual: &[Type],
        parameters: &[String],
        values: &mut HashMap<String, Type>,
    ) {
        for callbacks in [false, true] {
            for (field, value) in fields.iter().zip(actual) {
                if field.has_callable() == callbacks {
                    self.infer(field, value, parameters, values);
                }
            }
        }
    }

    /// Infer from all structurally corresponding components. A substitution is
    /// local to one instantiation and never rewrites a surrounding rigid binder.
    /// Conflicts are diagnosed at the argument, after all bindings are known.
    pub(super) fn infer(
        &self,
        expected: &Type,
        actual: &Type,
        parameters: &[String],
        values: &mut HashMap<String, Type>,
    ) {
        match (expected, actual) {
            (Type::Generic(n), value)
                if parameters.contains(n) && !matches!(value, Type::Never) =>
            {
                values
                    .entry(n.clone())
                    .and_modify(|existing| {
                        if *existing == Type::Any {
                            *existing = value.clone();
                        }
                    })
                    .or_insert_with(|| value.clone());
            }
            (Type::Function { .. }, Type::Callable(value)) => {
                let hint = expected.substitute(values);
                if let Some(projected) = self.project_callback(&hint, &value.0) {
                    self.infer(expected, &projected.ty, parameters, values);
                }
            }
            (_, Type::Union(choices)) if expected.has_callable() => {
                // A collection of callbacks can have distinct arities or
                // result types. Project each independently, then join only
                // the substitutions inferred at this argument position.
                let hint = expected.substitute(values);
                let mut joined = HashMap::<String, Type>::new();
                for choice in choices {
                    let mut branch = HashMap::new();
                    self.infer(&hint, choice, parameters, &mut branch);
                    for (name, item) in branch {
                        let current = joined.entry(name).or_insert(Type::Never);
                        if *current != Type::TooComplex {
                            *current = std::mem::replace(current, Type::Never).join(item);
                            if !current.within_limits() {
                                *current = Type::TooComplex;
                            }
                        }
                    }
                }
                let dynamic = choices.contains(&Type::Any);
                for (name, ty) in joined {
                    let ty = if dynamic { ty.join(Type::Any) } else { ty };
                    self.infer(&Type::Generic(name), &ty, parameters, values);
                }
            }
            (Type::Array(a), Type::Array(b))
            | (Type::Iterator(a), Type::Iterator(b))
            | (Type::Ref(a), Type::Ref(b)) => self.infer(a, b, parameters, values),
            (Type::Tuple(a), Type::Tuple(b)) => self.infer_fields(a, b, parameters, values),
            (Type::Applied(a, x), Type::Applied(b, y)) if a == b => {
                self.infer_fields(x, y, parameters, values);
            }
            // A concrete class carries the arguments of each interface it
            // implements. Follow the one required by this parameter, including
            // for nested calls and implicit callback hints. Do not substitute
            // the default for-loop protocol if a class offers both.
            (Type::Iterator(_) | Type::Applied(..), _) => {
                if let Some(id) = expected.owner()
                    && let Some(given) = self.implementation(actual, id)
                {
                    for (a, b) in expected.args().iter().zip(&given) {
                        self.infer(a, b, parameters, values);
                    }
                }
            }
            (Type::Dict(ak, av), Type::Dict(bk, bv)) => {
                self.infer(ak, bk, parameters, values);
                self.infer(av, bv, parameters, values);
            }
            (
                Type::Function {
                    params: a,
                    result: ar,
                },
                Type::Function {
                    params: b,
                    result: br,
                },
            ) => {
                for ((_, a), (_, b)) in a.iter().zip(b) {
                    self.infer(a, b, parameters, values);
                }
                self.infer(ar, br, parameters, values);
            }
            _ => {}
        }
    }
}
