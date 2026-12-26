//! Qualified function values and receiver-style calls share the ordinary
//! method and argument binders. A type name never captures a live instance.
use super::*;
use u_syntax::{ParameterKind, ParameterSpec, contracts::canonical_name};

/// Most native methods take only the positional parameters in the core
/// declarations. Reflect the additional slots accepted by special binders
/// as well, so Python callbacks and U's help agree about keyword arguments.
pub(super) fn native_signature(owner: &str, name: &str) -> Option<CallableSignature> {
    use ParameterKind::*;
    let method = contract::native_method(owner, name)?;
    let mut sig = CallableSignature {
        name: method.name.into(),
        params: Vec::new(),
        specs: Vec::new(),
        return_type: Some(method.result.into()),
    };
    let mut add = |name: &str, ty: &str, kind, optional| {
        sig.params.push((name.to_owned(), ty.to_owned(), optional));
        sig.specs.push(ParameterSpec { kind, optional });
    };
    match (owner, method.name) {
        ("str", "split") => {
            add("sep", "str | ()", PositionalOrNamed, true);
            add("maxSplit", "int", PositionalOrNamed, true);
        }
        ("Array", "sort" | "asSorted" | "toSorted" | "isSorted") => {
            add("key", "fn(T) -> any", KeywordOnly, true);
            add("reverse", "bool", KeywordOnly, true);
        }
        ("Dict", "get") => {
            add("key", "K", PositionalOnly, false);
            add("fallback", "any", PositionalOnly, true);
        }
        _ => {
            for p in method.params {
                add(&p.name, &p.annotation, PositionalOnly, false);
            }
        }
    }
    Some(sig)
}

impl MethodOwner {
    pub(super) fn name(&self) -> &str {
        match self {
            Self::Native(name) => name,
            Self::Class(class) => &class.name,
            Self::Interface(interface) => &interface.name,
        }
    }

    pub(super) fn accepts(&self, name: &str, count: usize) -> bool {
        let Some(count) = count.checked_sub(1) else {
            return false;
        };
        match self {
            Self::Native(owner) => match (*owner, name) {
                ("str", "split") => count <= 2,
                ("Dict", "get") => (1..=2).contains(&count),
                _ => contract::native_method(owner, name).is_some_and(|m| m.params.len() == count),
            },
            Self::Interface(owner) => owner
                .methods
                .iter()
                .find(|m| m.name == name)
                .is_some_and(|m| accepts_slots(&m.param_specs, count)),
            Self::Class(class) => class
                .lookup(name)
                .is_some_and(|(f, _)| accepts_slots(&f.specs, count)),
        }
    }

    pub(super) fn signature(
        &self,
        name: &str,
        function: impl FnOnce(&Function) -> CallableSignature,
    ) -> Option<CallableSignature> {
        let positional = ParameterSpec {
            kind: ParameterKind::PositionalOnly,
            optional: false,
        };
        let mut sig = match self {
            Self::Class(class) => function(&class.lookup(name)?.0),
            Self::Interface(interface) => {
                let m = interface.methods.iter().find(|m| m.name == name)?;
                CallableSignature {
                    name: name.into(),
                    params: m
                        .params
                        .iter()
                        .zip(&m.param_specs)
                        .map(|((n, t), s)| (n.clone(), t.clone(), s.optional))
                        .collect(),
                    specs: m.param_specs.clone(),
                    return_type: Some(m.return_type.clone()),
                }
            }
            Self::Native(owner) => native_signature(owner, name)?,
        };
        let receiver = match self {
            Self::Native("Array") => "Array<T>".to_string(),
            Self::Native("Dict") => "Dict<K, V>".to_string(),
            Self::Class(class) if !class.parameters.is_empty() => {
                format!("{}<{}>", self.name(), class.parameters.join(", "))
            }
            Self::Interface(interface) if !interface.type_params.is_empty() => {
                format!("{}<{}>", self.name(), interface.type_params.join(", "))
            }
            _ => self.name().to_string(),
        };
        sig.params.insert(0, ("self".into(), receiver, false));
        sig.specs.insert(0, positional);
        Some(sig)
    }
}

impl Session {
    pub(super) fn dynamic_eq(
        &self,
        value: Value,
        args: CallArgs,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let values = s.at(span, args.require_positional())?;
        let [other] = values.as_slice() else {
            return Err(s.error(span, "any::eq expects two values"));
        };
        Ok(Value::Bool(self.equal(&value, other, s, span)?))
    }

    pub(super) fn chain_function(
        &self,
        receiver: &Value,
        name: &str,
        frame: &Frame,
    ) -> Option<Value> {
        match receiver {
            // Modules and foreign descriptors have their own lookup rules.
            Value::Foreign(_)
            | Value::Module(_)
            | Value::Super(..)
            | Value::Enum(_)
            | Value::Interface(_)
            | Value::Class(_) => return None,
            Value::Instance(instance) => {
                let instance = instance.borrow();
                if instance.fields.contains_key(name) || instance.class.lookup(name).is_some() {
                    return None;
                }
            }
            Value::Tag(.., Some(owner))
                if name == "discriminator"
                    || owner
                        .methods
                        .contains_key(self.enum_member_name(owner, name)) =>
            {
                return None;
            }
            Value::Iterator(_) if name == "next" => return None,
            _ if contract::method(receiver, name).is_some() => return None,
            _ => {}
        }
        let binding = frame.env.binding(name)?;
        let cell = binding.borrow();
        match &cell.value {
            Value::Function(_)
            | Value::CheckedFunction(_)
            | Value::Native(_)
            | Value::Builtin(_)
            | Value::UnboundMethod(..)
            | Value::BoundMethod(..)
            | Value::BoundEnumMethod(..)
            | Value::TagConstructor(..)
            | Value::Method(..) => Some(cell.value.clone()),
            Value::Foreign(function) => {
                let function = function.clone();
                drop(cell);
                function.is_callable().then_some(Value::Foreign(function))
            }
            _ => None,
        }
    }

    pub(super) fn qualified(
        &self,
        target: &Expr,
        name: &str,
        frame: &Frame,
        span: &Span,
    ) -> Outcome<Value> {
        let s = &frame.source;
        // Built-in type names live in the type namespace. In value position
        // the same words can be conversion functions, or have no binding.
        let native = if let ExprKind::Name(word) = &target.kind {
            match word.as_str() {
                "Array" => Some("Array"),
                "Dict" | "dict" => Some("Dict"),
                "int" => Some("int"),
                "float" => Some("float"),
                "bool" => Some("bool"),
                "str" => Some("str"),
                "any" => Some("any"),
                _ => None,
            }
        } else {
            None
        };
        let owner = if let Some(owner) = native {
            MethodOwner::Native(owner)
        } else {
            match self.raw(target, frame)? {
                Value::Class(class) => MethodOwner::Class(class),
                Value::Interface(interface) => MethodOwner::Interface(interface),
                value @ Value::Enum(_) => return self.member(value, name, s, span),
                _ => return Err(s.error(&target.span, "expected a type before `::`")),
            }
        };
        let method = match &owner {
            MethodOwner::Native(owner) => contract::native_method(owner, name).map(|m| m.name),
            MethodOwner::Class(class) => class.lookup(name).map(|_| name),
            MethodOwner::Interface(interface) => {
                let name = if matches!(self.prelude.get(&interface.name), Some(Value::Interface(core)) if Rc::ptr_eq(&core, interface)) {
                    canonical_name(&interface.name, name)
                } else { name };
                interface.methods.iter().find(|m| m.name == name).map(|_| name)
            }
        }.ok_or_else(|| s.error(span, format!("{} has no method `{name}`", owner.name())))?;
        Ok(Value::UnboundMethod(owner, method.into()))
    }

    pub(super) fn bind_qualified(
        &self,
        owner: MethodOwner,
        name: &str,
        target: Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        match (&owner, &target) {
            (MethodOwner::Class(class), Value::Instance(instance))
                if instance.borrow().class.derives_from(class) =>
            {
                // Parent::method explicitly selects the parent implementation.
                let (method, class) = class
                    .lookup(name)
                    .ok_or_else(|| s.error(span, format!("unknown method `{name}`")))?;
                return Ok(Value::BoundMethod(instance.clone(), method, class));
            }
            (MethodOwner::Interface(interface), Value::Instance(instance))
                if instance
                    .borrow()
                    .class
                    .implements_declaration(Rc::as_ptr(interface)) =>
            {
                return self.bound(instance.clone(), name, s, span);
            }
            (MethodOwner::Interface(interface), _) if matches!(self.prelude.get(&interface.name), Some(Value::Interface(core)) if Rc::ptr_eq(&core, interface)) =>
            {
                let matches = match interface.name.as_str() {
                    "Iterable" => matches!(
                        target,
                        Value::Array(_)
                            | Value::View(_)
                            | Value::Dict(_)
                            | Value::Str(_)
                            | Value::Tuple(_)
                            | Value::Iterator(_)
                    ),
                    "Iterator" => matches!(target, Value::Iterator(_)),
                    _ => contract::native_owner(&target).is_some_and(|kind| {
                        contract::operator(kind, &interface.name, name).is_ok()
                    }),
                };
                if matches {
                    return self.member(target, name, s, span);
                }
            }
            (MethodOwner::Native(kind), _) if contract::native_owner(&target) == Some(*kind) => {
                return self.member(target, name, s, span);
            }
            _ => {}
        }
        Err(s.error(
            span,
            format!(
                "{}::{name} expected a {} receiver, found {}",
                owner.name(),
                owner.name(),
                target.kind()
            ),
        ))
    }

    // Enum identity matters. A user enum that happens to be called Option
    // must not acquire the bundled type's compatibility spellings.
    pub(super) fn enum_member_name<'n>(&self, owner: &Rc<EnumType>, name: &'n str) -> &'n str {
        if name.contains('_')
            && matches!(owner.name.as_str(), "Option" | "Result")
            && matches!(self.prelude.get(&owner.name), Some(Value::Enum(core)) if Rc::ptr_eq(owner, &core))
        {
            canonical_name(&owner.name, name)
        } else {
            name
        }
    }
}
