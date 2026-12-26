//! Class and enum construction, method signatures and explicit interfaces.
use super::*;
use std::collections::BTreeSet;
use u_syntax::{Decorator, EnumDiscriminant, EnumVariant, EnumVariantKind, Stmt};

impl Checker<'_> {
    pub(super) fn add_receiver(&mut self, id: &str, span: &Span) {
        self.bind("self", Binding::new(self.instance(id)), span);
        if let Some(parent) = &self.shapes[id].parent {
            self.bind("super", Binding::new(Type::Named(parent.clone())), span);
        }
    }

    pub(super) fn class(&mut self, stmt: &Stmt) {
        let Stmt::Class {
            name,
            superclass,
            type_params,
            body,
            lang,
            decorators,
            span,
            public,
        } = stmt
        else {
            return;
        };
        self.publish(name, *public, span);
        self.link_policy(stmt, None);
        let Some(id) = self.shape_id(name, Kind::Class, type_params, span, lang.is_some()) else {
            return;
        };
        if let Some(parent) = superclass {
            if let Some(super_id) = self.type_id(parent)
                && self
                    .shapes
                    .get(&super_id)
                    .is_some_and(|s| s.kind == Kind::Class && !s.intrinsic)
            {
                let base = Type::Named(super_id.clone());
                if self.lineage(&base).any(|(ancestor, _)| ancestor == id) {
                    self.error(span, format!("inheritance cycle involving `{name}`"));
                } else {
                    self.shape_mut(&id).parent = Some(super_id);
                }
            } else {
                self.error(span, format!("unknown or invalid superclass `{parent}`"));
            }
        }
        self.scoped(|this| {
            this.add_generics(type_params, span);
            let parent = this.shapes[&id].parent.clone().map(Type::Named);
            for item in body {
                match item {
                    Stmt::Def { name, span, .. } => {
                        let signature = this.method_signature(&id, item);
                        if parent.as_ref().is_some_and(|ty| {
                            this.lineage(ty).any(|(_, s)| s.fields.contains_key(name))
                        }) {
                            this.error(
                                span,
                                format!("method `{name}` conflicts with inherited field"),
                            );
                        } else if let Some(base) =
                            parent.as_ref().and_then(|ty| this.class_member(ty, name))
                            && let Some(reason) = signature_mismatch(
                                &base,
                                &signature,
                                this.assignable(&base.ty, &signature.ty),
                            )
                        {
                            this.error(
                                span,
                                format!("incompatible override of `{name}`: {reason}"),
                            );
                        }
                        if this
                            .shape_mut(&id)
                            .methods
                            .insert(name.clone(), signature)
                            .is_some()
                        {
                            this.error(span, format!("duplicate method `{name}`"));
                        }
                    }
                    Stmt::Let { .. } => {}
                    _ => this.error(span, "class bodies can only contain fields and methods"),
                }
            }
            // Fields are evaluated in declaration order. Earlier fields and
            // inherited defaults are visible through the new receiver.
            this.invocation_scope(|this| {
                this.add_receiver(&id, span);
                for item in body {
                    if let Stmt::Let {
                        name,
                        annotation,
                        value,
                        constant,
                        decorators,
                        span,
                        public,
                        ..
                    } = item
                    {
                        this.reject_decorators(decorators);
                        if *public {
                            this.error(span, "class fields cannot be marked pub");
                        }
                        let shape = &this.shapes[&id];
                        if shape.fields.contains_key(name)
                            || shape.methods.contains_key(name)
                            || parent
                                .as_ref()
                                .is_some_and(|ty| this.class_member(ty, name).is_some())
                        {
                            this.error(span, format!("duplicate or inherited member `{name}`"));
                        }
                        let field = if let Some(ty) = annotation {
                            let expected = this.annotation(ty, span);
                            let inferred = this.expression_expected(value, Some(&expected));
                            this.ascribe(expected, inferred, &value.span)
                        } else {
                            this.expression(value)
                        };
                        this.shape_mut(&id)
                            .fields
                            .insert(name.clone(), field.with_const(*constant));
                    }
                }
            });
            this.method_bodies(&id, body, true);
        });
        self.decorate_object(name, &id, decorators);
    }

    fn method_signature(&mut self, id: &str, stmt: &Stmt) -> Binding {
        let Stmt::Def {
            name,
            body,
            params,
            return_type,
            type_params,
            span,
            lang,
            decorators,
            public,
            ..
        } = stmt
        else {
            return Binding::new(Type::Any);
        };
        if *public {
            self.error(span, "methods cannot be marked pub");
        }
        if name == "init"
            && self.shapes[id].kind == Kind::Class
            && matches!(body.kind, u_syntax::ExprKind::GeneratorBody(_))
        {
            self.error(&body.span, "a constructor cannot be a generator");
        }
        if lang.is_none() {
            self.reject_decorators(decorators);
        } else if !self.shapes[id].intrinsic {
            self.error(
                span,
                "`@lang` methods require their declared intrinsic owner",
            );
        }
        let policy = self.link_policy(stmt, Some(source_name(id)));
        self.signature(params, return_type, type_params, span, policy)
    }

    fn method_bodies(&mut self, id: &str, body: &[Stmt], receiver: bool) {
        if self.bootstrap {
            return;
        }
        for item in body {
            if let Stmt::Def {
                name,
                params,
                body,
                lang: None,
                ..
            } = item
                && let Some(signature) = self.shapes[id].methods.get(name).cloned()
            {
                self.function_body(&signature, params, body, receiver.then_some(id));
            }
        }
    }

    fn decorate_object(&mut self, name: &str, id: &str, decorators: &[Decorator]) {
        if decorators.is_empty() || self.shapes[id].intrinsic {
            return;
        }
        let object = Binding::new(Type::Object(id.into()));
        let decorated = self.decorate(object, decorators);
        self.local().values.insert(name.into(), decorated);
    }

    pub(super) fn enumeration(&mut self, stmt: &Stmt) {
        let Stmt::Enum {
            name,
            type_params,
            discriminator_type,
            variants,
            methods,
            decorators,
            span,
            public,
        } = stmt
        else {
            return;
        };
        self.publish(name, *public, span);
        let Some(id) = self.shape_id(name, Kind::Enum, type_params, span, false) else {
            return;
        };
        self.scoped(|this| {
            this.add_generics(type_params, span);
            let discriminator = discriminator_type
                .as_ref()
                .map(|t| this.annotation(t, span));
            if let Some(ty) = &discriminator
                && !matches!(ty, Type::Int | Type::Float | Type::Bool | Type::Str)
            {
                this.error(span, "enum discriminators must be int, float, bool, or str");
            }
            this.shape_mut(&id).discriminator = discriminator.clone();
            let mut seen = HashSet::new();
            for v in variants {
                if let Some(value) = &v.discriminator {
                    let (ty, key) = match value {
                        EnumDiscriminant::Int(n) => (Type::Int, n.to_string()),
                        EnumDiscriminant::Float(n) => (
                            Type::Float,
                            if *n == 0.0 { "0".into() } else { n.to_string() },
                        ),
                        EnumDiscriminant::Bool(b) => (Type::Bool, b.to_string()),
                        EnumDiscriminant::Str(s) => (Type::Str, s.clone()),
                    };
                    if Some(&ty) != discriminator.as_ref() {
                        this.error(
                            &v.span,
                            "enum discriminator does not match its declared type",
                        );
                    }
                    if !seen.insert(key) {
                        this.error(&v.span, "duplicate enum discriminator");
                    }
                }
                let mut constructor = this.constructor(&id, v);
                constructor.variant = Some((id.clone(), v.name.clone()));
                if this
                    .shape_mut(&id)
                    .variants
                    .insert(v.name.clone(), constructor)
                    .is_some()
                {
                    this.error(&v.span, format!("duplicate enum variant `{}`", v.name));
                }
            }
            for method in methods {
                if let Stmt::Def { name, span, .. } = method {
                    let binding = this.method_signature(&id, method);
                    let shape = this.shape_mut(&id);
                    if shape.variants.contains_key(name)
                        || shape.methods.insert(name.clone(), binding).is_some()
                        || name == "discriminator"
                    {
                        this.error(span, format!("duplicate or reserved enum member `{name}`"));
                    }
                }
            }
        });
        for variant in variants {
            let binding = self.shapes[&id].variants[&variant.name].clone();
            self.bind(&variant.name, binding, &variant.span);
            self.publish(&variant.name, *public, &variant.span);
        }
        self.scoped(|this| {
            this.add_generics(type_params, span);
            this.method_bodies(&id, methods, false);
        });
        self.decorate_object(name, &id, decorators);
    }

    fn constructor(&mut self, id: &str, variant: &EnumVariant) -> Binding {
        let parameters = self.shapes[id].generics.clone();
        let (params, policy) = match &variant.kind {
            EnumVariantKind::Unit => {
                return Binding::new(Type::named(id, vec![Type::Any; parameters.len()]));
            }
            EnumVariantKind::Tuple(types) => (
                types
                    .iter()
                    .map(|t| (String::new(), self.annotation(t, &variant.span)))
                    .collect(),
                Policy::Positional,
            ),
            EnumVariantKind::Fields(fields) => {
                let mut seen = HashSet::new();
                let params = fields
                    .iter()
                    .map(|(name, t)| {
                        if !seen.insert(name) {
                            self.error(&variant.span, format!("duplicate variant field `{name}`"));
                        }
                        (name.clone(), self.annotation(t, &variant.span))
                    })
                    .collect();
                (params, Policy::Fields)
            }
        };
        Binding::function(params, self.instance(id), &parameters, policy)
    }

    pub(super) fn implementation_block(&mut self, stmt: &Stmt) {
        let Stmt::Impl {
            target,
            target_args,
            decorators,
            span,
            ..
        } = stmt
        else {
            return;
        };
        self.reject_decorators(decorators);
        let Some(id) = self.local().types.get(target).cloned() else {
            self.error(
                span,
                format!(
                    "class `{target}` must be declared in the same scope as its implementation"
                ),
            );
            return;
        };
        if !self.local().declared_types.contains(&id) {
            self.error(span, "cannot implement an imported class");
            return;
        }
        let shape = &self.shapes[&id];
        if shape.kind != Kind::Class {
            self.error(span, format!("invalid implementation target `{target}`"));
            return;
        }
        let type_params = shape.generics.clone();
        if !target_args.is_empty() && target_args != &type_params {
            self.error(
                span,
                "an implementation must cover every declared type parameter of the target",
            );
        }
        self.scoped(|this| {
            this.add_generics(&type_params, span);
            this.check_implementation(&id, stmt);
        });
    }

    fn check_implementation(&mut self, id: &str, stmt: &Stmt) {
        let Stmt::Impl {
            interface,
            interface_args,
            callable,
            body,
            span,
            ..
        } = stmt
        else {
            return;
        };
        if let Some(call) = callable {
            if self.class_member(&self.instance(id), "call").is_some() || self.shapes[id].intrinsic
            {
                self.error(span, "duplicate or invalid callable implementation");
                return;
            }
            let signature =
                self.signature(&call.params, &call.return_type, &[], span, Policy::Ordinary);
            let shape = self.shape_mut(id);
            shape.callable = Some(signature.clone());
            shape.methods.insert("call".into(), signature.clone());
            self.function_body(&signature, &call.params, &call.body, Some(id));
            return;
        }
        let Some(protocol) = self
            .type_id(interface)
            .filter(|id| self.shapes[id].kind == Kind::Interface)
        else {
            self.error(span, format!("unknown interface `{interface}`"));
            return;
        };
        let expected = self.shapes[&protocol].clone();
        let receiver = self.instance(id);
        if self.implementation(&receiver, &protocol).is_some() {
            self.error(span, format!("duplicate implementation of `{interface}`"));
            return;
        }
        let mut members = HashMap::new();
        let mut substitutions = HashMap::new();
        if !interface_args.is_empty() {
            if interface_args.len() != expected.generics.len() {
                self.error(
                    span,
                    format!(
                        "interface `{interface}` expects {} type arguments",
                        expected.generics.len()
                    ),
                );
            }
            for (parameter, argument) in expected.generics.iter().zip(interface_args) {
                substitutions.insert(parameter.clone(), self.annotation(argument, span));
            }
        }
        for item in body {
            let Stmt::Def {
                name, span, lang, ..
            } = item
            else {
                self.error(span, "only methods are allowed in an implementation");
                continue;
            };
            let signature = self.method_signature(id, item);
            let name = u_syntax::contracts::canonical_name(&protocol, name);
            if let Some(existing) = self.class_member(&receiver, name)
                && !(self.shapes[id].intrinsic && lang.is_some() && signature == existing)
            {
                self.error(span, format!("conflicting implementation of `{name}`"));
            }
            if let Some(contract) = expected.methods.get(name) {
                if interface_args.is_empty() {
                    self.infer(
                        &contract.ty,
                        &signature.ty,
                        &expected.generics,
                        &mut substitutions,
                    );
                }
            } else {
                self.error(span, format!("`{name}` is not a method of `{interface}`"));
            }
            if members.insert(name.to_owned(), signature).is_some() {
                self.error(span, format!("duplicate implementation method `{name}`"));
            }
        }
        for parameter in &expected.generics {
            if !substitutions.contains_key(parameter) {
                self.error(
                    span,
                    format!("cannot infer `{parameter}` for `{interface}`"),
                );
            }
        }
        for name in expected.methods.keys().collect::<BTreeSet<_>>() {
            if u_syntax::contracts::canonical_name(&protocol, name) != name {
                continue;
            }
            let Some(found) = members.get(name) else {
                self.error(span, format!("missing method `{name}` for `{interface}`"));
                continue;
            };
            let required = expected.methods[name].instantiate(&substitutions);
            if let Some(reason) = signature_mismatch(&required, found, required.ty == found.ty) {
                self.error(span, format!("incompatible method `{name}`: {reason}"));
            }
        }
        let arguments = expected
            .generics
            .iter()
            .map(|p| substitutions.get(p).cloned().unwrap_or(Type::Any))
            .collect();
        let counterpart = match protocol.as_str() {
            "Iterator" => Some("Iterable"),
            "Iterable" => Some("Iterator"),
            _ => None,
        };
        let shape = self.shape_mut(id);
        for &(owner, old, canonical) in u_syntax::contracts::CORE_ALIASES {
            if owner == protocol
                && let Some(method) = members.get(canonical).cloned()
            {
                shape.methods.entry(old.into()).or_insert(method);
            }
        }
        shape.implementations.insert(protocol, arguments);
        shape.methods.extend(members);
        if let Some(other) = counterpart {
            self.check_iteration_contracts(id, other, span);
        }
        self.method_bodies(id, body, true);
    }

    // Direct iteration always prefers next(), even through an Iterable<T>
    // formal. Its result must therefore satisfy that protocol's item type.
    // A later base implementation can also complete a pair on a subclass.
    fn check_iteration_contracts(&mut self, id: &str, other: &str, span: &Span) {
        let mut candidates = vec![id.to_owned()];
        for (name, shape) in &self.shapes {
            if shape.implementations.contains_key(other)
                && relations::lineage(&self.shapes, shape.parent.as_deref())
                    .any(|(ancestor, _)| ancestor == id)
            {
                candidates.push(name.clone());
            }
        }
        candidates[1..].sort_unstable();
        for name in candidates {
            let ty = self.instance(&name);
            if let Some(cursor) = self.implementation(&ty, "Iterator")
                && let Some(sequence) = self.implementation(&ty, "Iterable")
                && let ([item], [expected]) = (cursor.as_slice(), sequence.as_slice())
                && !self.assignable(expected, item)
            {
                let (expected, item) = expected.distinguish(item);
                self.error(span, format!(
                    "incompatible iteration protocols for {ty}: Iterator<{item}> takes precedence and its items must satisfy Iterable<{expected}>"
                ));
            }
        }
    }
}

/// Function types alone omit labels, calling conventions and defaults.
/// Compare every slot, even when ordinary parameters use an empty specs vec.
pub(super) fn signature_mismatch(
    expected: &Binding,
    actual: &Binding,
    types_match: bool,
) -> Option<String> {
    let (Type::Function { params: a, .. }, Type::Function { params: b, .. }) =
        (&expected.ty, &actual.ty)
    else {
        return Some("expected a method".into());
    };
    if expected.parameters != actual.parameters {
        return Some("generic parameters differ".into());
    }
    for (i, ((name, _), (other, _))) in a.iter().zip(b).enumerate() {
        if name != other {
            return Some(format!("expected parameter `{name}`, found `{other}`"));
        }
        let required = expected.param_specs.get(i).copied().unwrap_or_default();
        let found = actual.param_specs.get(i).copied().unwrap_or_default();
        if required.kind != found.kind {
            let kind = |kind| match kind {
                ParameterKind::PositionalOnly => "positional-only",
                ParameterKind::PositionalOrNamed => "positional or named",
                ParameterKind::KeywordOnly => "keyword-only",
                ParameterKind::VarPositional => "variadic positional",
                ParameterKind::VarKeyword => "variadic keyword",
            };
            return Some(format!(
                "parameter `{name}` must be {}, found {}",
                kind(required.kind),
                kind(found.kind)
            ));
        }
        if required.optional && !found.optional {
            return Some(format!("parameter `{name}` must retain a default"));
        }
    }
    (!types_match).then(|| format!("expected {}, found {}", expected.ty, actual.ty))
}
