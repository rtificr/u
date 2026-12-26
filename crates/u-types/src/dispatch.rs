//! Qualified method values and receiver-style calls to visible functions.
//! The ordinary binder still owns all explicit arguments and callback hints.
use super::*;
use arguments::{Argument, Literal, Origin};
use expressions::deref_once;
use u_syntax::{Expr, ExprKind, contracts::CORE_ALIASES};

/// Resolve against the declaration identity before type display removes
/// module-local suffixes. Never suggest a change to an arbitrary host field.
fn preferred_member(ty: &Type, name: &str) -> Option<&'static str> {
    let owner = match deref_once(ty) {
        Type::Union(choices) => {
            let (first, rest) = choices.split_first()?;
            let suggestion = preferred_member(first, name)?;
            return rest
                .iter()
                .all(|ty| preferred_member(ty, name) == Some(suggestion))
                .then_some(suggestion);
        }
        Type::Object(id) => id.as_str(),
        ty => ty.owner()?,
    };
    match (owner, name) {
        // The alias retains its former parameter name for introspection.
        ("Array", "append") => Some("push"),
        _ => u_syntax::contracts::renamed_member(owner, name),
    }
}

impl Checker<'_> {
    pub(super) fn suggest_member(&mut self, owner: &Type, name: &str, span: &Span) {
        if let Some(current) = preferred_member(owner, name) {
            self.preferred_names.insert(span.clone(), current);
        }
    }

    pub(super) fn suggest_prelude(&mut self, name: &str, span: &Span) {
        if let Some(current) = u_syntax::contracts::renamed_member("prelude", name)
            && !self
                .scopes
                .iter()
                .skip(1)
                .any(|scope| scope.values.contains_key(name))
        {
            self.preferred_names.insert(span.clone(), current);
        }
    }

    pub(super) fn install_module_aliases(&mut self, module: &str) {
        let values = &mut self.local().values;
        for &(owner, old, canonical) in CORE_ALIASES {
            if owner == module
                && let Some(value) = values.get(canonical).cloned()
            {
                values.entry(old.into()).or_insert(value);
            }
        }
    }

    pub(super) fn install_core_aliases(&mut self) {
        self.install_module_aliases("prelude");
        for &(owner, old, canonical) in CORE_ALIASES {
            if let Some(shape) = self.shapes.get_mut(owner) {
                let methods = &mut Arc::make_mut(shape).methods;
                if let Some(method) = methods.get(canonical).cloned() {
                    methods.entry(old.into()).or_insert(method);
                }
            }
        }
    }

    pub(super) fn qualified(&mut self, target: &Expr, name: &str, span: &Span) -> Binding {
        // Core types and interfaces can occupy only the type namespace.
        // In particular, str in expression position is also a conversion.
        let declared = match &target.kind {
            ExprKind::Name(name) if reserved_class_name(name) && name != "Iterator" => {
                self.type_id(if name == "dict" { "Dict" } else { name })
            }
            // An interface has no ordinary value binding in the checker.
            // Class and enum values, their aliases and any shadowing locals
            // must go through normal expression lookup.
            ExprKind::Name(name) => self
                .scopes
                .iter()
                .rev()
                .find(|scope| scope.types.contains_key(name) || scope.values.contains_key(name))
                .and_then(|scope| {
                    (!scope.values.contains_key(name)).then(|| scope.types[name].clone())
                }),
            ExprKind::Member {
                target: root, name, ..
            } => {
                if let ExprKind::Name(module) = &root.kind {
                    self.type_id(&format!("{module}.{name}"))
                } else {
                    None
                }
            }
            _ => None,
        };
        let ty = if let Some(owner) = declared {
            let object = Type::Object(owner);
            self.record_type(&target.span, &Binding::new(object.clone()));
            object
        } else {
            self.expr(target)
        };
        let Type::Object(owner) = &ty else {
            if !matches!(ty, Type::Any | Type::Never) {
                self.error(
                    &target.span,
                    format!("expected a type before `::`, found {ty}"),
                );
            }
            return Binding::new(Type::Any);
        };
        self.suggest_member(&ty, name, span);
        let Some(shape) = self.shapes.get(owner) else {
            return Binding::new(Type::Any);
        };
        if shape.kind == Kind::Enum {
            return self.member(&ty, name, span);
        }
        let instance = self.instance(owner);
        // Dynamic values have no single nominal owner. Qualifying `any`
        // selects the explicit core declaration without changing lookup on
        // ordinary dynamically typed receivers.
        let lookup = if instance == Type::Any {
            &Type::Named(owner.clone())
        } else {
            &instance
        };
        if !shape.foreign
            && self
                .lineage(lookup)
                .any(|(_, shape)| shape.methods.contains_key(name))
            && let Some(mut method) = self.class_member(lookup, name)
            && let Type::Function { params, .. } = &mut method.ty
        {
            method.unbound = true;
            method.parameters.extend(shape.generics.iter().cloned());
            method
                .param_specs
                .resize(params.len(), ParameterSpec::default());
            params.insert(0, ("self".into(), instance));
            method.param_specs.insert(
                0,
                ParameterSpec {
                    kind: ParameterKind::PositionalOnly,
                    optional: false,
                },
            );
            return method;
        }
        self.error(
            span,
            format!("{} has no method `{name}`", source_name(owner)),
        );
        Binding::new(Type::Any)
    }

    /// Specialize a qualified method when its first actual argument becomes
    /// known. A reference selects the same method but keeps the live receiver.
    pub(super) fn bind_receiver(&self, signature: &Binding, actual: &Type) -> Option<Binding> {
        fn alternatives(ty: &Type) -> &[Type] {
            match ty {
                Type::Union(items) => items,
                _ => std::slice::from_ref(ty),
            }
        }
        // Split before and after dereferencing exactly once. Each possible
        // receiver must have the method, and its remaining arguments retain
        // that receiver's constraints. In particular, [int] | [str] never
        // becomes a writable [int | str].
        let mut sources = alternatives(actual)
            .iter()
            .map(deref_once)
            .flat_map(alternatives);
        let first = self.bind_single_receiver(signature, sources.next()?)?;
        let mut choices = Vec::new();
        let mut budget = model::TYPE_NODE_LIMIT - 1;
        for source in sources {
            let choice = self.bind_single_receiver(signature, source)?;
            if choice == first || choices.contains(&choice) {
                continue;
            }
            if !choice.ty.fits_child(&mut budget) {
                return Some(Binding::new(Type::TooComplex));
            }
            choices.push(choice);
        }
        if choices.is_empty() {
            return Some(first);
        }
        if !first.ty.fits_child(&mut budget) {
            return Some(Binding::new(Type::TooComplex));
        }
        choices.insert(0, first);
        let ty = choices
            .iter()
            .fold(Type::Never, |ty, b| ty.join(b.ty.clone()));
        let mut bound = Binding::new(ty);
        bound.call_choices = Some(choices.into());
        Some(bound)
    }

    fn bind_single_receiver(&self, signature: &Binding, actual: &Type) -> Option<Binding> {
        let mut bound = signature.clone();
        let Type::Function { params, .. } = &mut bound.ty else {
            return None;
        };
        let (_, expected) = params.remove(0);
        let owner = if expected == Type::Any {
            "any"
        } else {
            expected.owner()?
        };
        let shape = self.shapes.get(owner)?;
        let concrete = if owner == "any" || matches!(actual, Type::Any | Type::Never) {
            Type::Any
        } else if actual.owner() == Some(owner) {
            actual.clone()
        } else if let Some(args) = self.implementation(actual, owner) {
            Type::named(owner, args)
        } else if owner == "Iterable"
            && matches!(
                actual,
                Type::Array(_) | Type::Dict(_, _) | Type::Str | Type::Tuple(_) | Type::Iterator(_)
            )
        {
            Type::named(owner, vec![self.iteration_type(actual)?])
        } else if self.lineage(actual).any(|(id, _)| id == owner) {
            Type::Any
        } else {
            return None;
        };
        bound.unbound = false;
        bound.param_specs.remove(0);
        if bound
            .param_specs
            .iter()
            .all(|s| *s == ParameterSpec::default())
        {
            bound.param_specs.clear();
        }
        let mut bound = bound.instantiate(&shape.subst(&concrete));
        if bound.policy == Policy::ArraySort
            && let Some(key) = bound.param_specs.first_mut()
        {
            key.optional = !matches!(actual, Type::Array(item) if !ordering::ordered(item));
        }
        Some(bound)
    }

    /// A free function is a valid fallback only if no possible receiver
    /// supplies the name. Follow the same reference and union steps as
    /// member lookup, including fields and unknown host attributes.
    fn can_chain(&self, ty: &Type, name: &str) -> bool {
        let ty = deref_once(ty);
        if let Type::Union(items) = ty {
            return !items.is_empty() && items.iter().all(|item| self.can_chain(item, name));
        }
        !matches!(
            ty,
            Type::Any | Type::Never | Type::Module(_) | Type::Object(_)
        ) && !self.foreign_instance(ty)
            && !self.opaque_host(ty)
            && !self.lineage(ty).any(|(_, shape)| {
                shape.methods.contains_key(name)
                    || shape.fields.contains_key(name)
                    || name == "discriminator" && shape.discriminator.is_some()
            })
    }

    pub(super) fn call_target(&mut self, callee: &Expr) -> (Binding, Option<Argument>) {
        let ExprKind::Member {
            target,
            name,
            qualified: false,
        } = &callee.kind
        else {
            return (self.expression(callee), None);
        };
        let mut implicit = None;
        let callable = self.checked_expression(callee, |this| {
            let receiver = this.expression(target);
            if this.can_chain(&receiver.ty, name)
                && let Some(function) = this.value(name).cloned()
                && matches!(&function.ty, Type::Function { params, .. } if !params.is_empty())
            {
                this.suggest_prelude(name, &callee.span);
                implicit = Some(Argument {
                    label: None,
                    value: receiver,
                    span: target.span.clone(),
                    origin: Origin::Direct,
                    literal: Literal::of(target, None),
                });
                return function;
            }
            this.suggest_member(&receiver.ty, name, &callee.span);
            this.member(&receiver.ty, name, &callee.span)
        });
        (callable, implicit)
    }
}
