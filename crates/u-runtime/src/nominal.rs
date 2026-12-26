//! Resolve nominal annotations in their defining lexical environment.
//! Keep weak identities beside the type information so a collection element
//! or callback can still be checked after a module alias goes out of scope.
use super::*;
use std::rc::Weak;

#[derive(Clone)]
enum Identity {
    Class(Weak<Class>),
    Enum(Weak<EnumType>),
    Interface(Weak<Interface>),
    Foreign(Rc<dyn foreign::ForeignType>),
    NonType,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Names(Option<Rc<HashMap<String, Identity>>>);

#[derive(Clone, PartialEq)]
pub(crate) struct Hint {
    pub ty: Type,
    pub names: Names,
}
impl Hint {
    pub fn resolve(ty: Type, env: &Env) -> Self {
        let mut names = Names::default();
        names.include(&ty, env);
        Self {
            ty: env.instantiate(&ty),
            names,
        }
    }
}
impl Names {
    pub fn hint(&self, ty: &Type) -> Hint {
        Hint {
            ty: ty.clone(),
            names: self.clone(),
        }
    }

    pub fn signature(params: &[(String, Type)], result: Option<&Type>, env: &Env) -> Self {
        let mut names = Self::default();
        for ty in params.iter().map(|(_, ty)| ty).chain(result) {
            names.include(ty, env);
        }
        names
    }
    fn resolve(&mut self, name: &str, env: &Env) {
        if let Some(parameter) = env.parameter(name) {
            self.extend(&parameter.names);
            return;
        }
        if self.get(name).is_some() {
            return;
        }
        let mut parts = name.split('.');
        let Some(binding) = parts.next().and_then(|name| env.binding(name)) else {
            return;
        };
        let (mut current, dynamic_import) = {
            let root = binding.borrow();
            (root.value.clone(), root.dynamic_import)
        };
        if dynamic_import {
            let identity = match current {
                Value::Foreign(object) => {
                    let Some(token) = object.nominal_type(&parts.collect::<Vec<_>>()) else {
                        // Embedders may expose values without nominal type support.
                        return;
                    };
                    Identity::Foreign(token)
                }
                _ => Identity::NonType,
            };
            Rc::make_mut(self.0.get_or_insert_with(Rc::default)).insert(name.into(), identity);
            return;
        }
        for part in parts {
            let Value::Module(module) = current else {
                return;
            };
            let Some(binding) = module.borrow().get_export(part) else {
                return;
            };
            current = binding.borrow().value.clone();
        }
        let identity = match current {
            Value::Class(owner) => Identity::Class(Rc::downgrade(&owner)),
            Value::Enum(owner) => Identity::Enum(Rc::downgrade(&owner)),
            Value::Interface(owner) => Identity::Interface(Rc::downgrade(&owner)),
            _ => return,
        };
        Rc::make_mut(self.0.get_or_insert_with(Rc::default)).insert(name.into(), identity);
    }
    pub fn include(&mut self, ty: &Type, env: &Env) {
        match ty {
            Type::Named(name) | Type::Generic(name) => self.resolve(name, env),
            Type::Applied(name, args) => {
                self.resolve(name, env);
                for arg in args {
                    self.include(arg, env);
                }
            }
            Type::Tuple(items) | Type::Union(items) => {
                for item in items {
                    self.include(item, env);
                }
            }
            Type::Ref(inner) | Type::Array(inner) | Type::Iterator(inner) => {
                self.include(inner, env)
            }
            Type::Dict(k, v) => {
                self.include(k, env);
                self.include(v, env);
            }
            Type::Function { params, result } => {
                for (_, ty) in params {
                    self.include(ty, env);
                }
                self.include(result, env);
            }
            _ => (),
        }
    }
    fn extend(&mut self, other: &Self) {
        if let Some(extra) = other.0.as_deref() {
            Rc::make_mut(self.0.get_or_insert_with(Rc::default)).extend(extra.clone());
        }
    }
    fn get(&self, name: &str) -> Option<&Identity> {
        self.0.as_deref()?.get(name)
    }
    pub fn host_type(&self, name: &str) -> Result<Option<&dyn foreign::ForeignType>, String> {
        match self.get(name) {
            Some(Identity::Foreign(token)) => Ok(Some(token.as_ref())),
            Some(Identity::NonType) => Err(format!("imported binding `{name}` is not a class")),
            _ => Ok(None),
        }
    }
    pub fn is_foreign(&self, name: &str) -> bool {
        self.get(name).is_none()
    }
    pub fn enumeration(&self, name: &str, owner: &Rc<EnumType>) -> bool {
        match self.get(name) {
            Some(Identity::Enum(ty)) => ty.as_ptr() == Rc::as_ptr(owner),
            None => owner.name == name,
            _ => false,
        }
    }
    pub fn instance(&self, name: &str, owner: &Rc<Class>) -> bool {
        let Some(identity) = self.get(name) else {
            return owner.conforms(name);
        };
        if let Identity::Interface(ty) = identity {
            return owner.implements_declaration(ty.as_ptr());
        }
        let mut here = Some(owner);
        while let Some(class) = here {
            if matches!(identity, Identity::Class(ty) if ty.as_ptr() == Rc::as_ptr(class)) {
                return true;
            }
            here = class.parent.as_ref();
        }
        false
    }
}

impl PartialEq for Identity {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Class(x), Self::Class(y)) => x.ptr_eq(y),
            (Self::Interface(x), Self::Interface(y)) => x.ptr_eq(y),
            (Self::Enum(x), Self::Enum(y)) => x.ptr_eq(y),
            (Self::Foreign(x), Self::Foreign(y)) => Rc::ptr_eq(x, y) || x.same(y.as_ref()),
            (Self::NonType, Self::NonType) => true,
            _ => false,
        }
    }
}

impl Hint {
    // Identity of a captured annotation snapshot. Unlike equivalent(),
    // this cannot call the host while assignment holds its target cells.
    pub(super) fn unchanged(&self, previous: &Self) -> bool {
        self.ty == previous.ty
            && match (&self.names.0, &previous.names.0) {
                (None, None) => true,
                (Some(now), Some(then)) => Rc::ptr_eq(now, then),
                _ => false,
            }
    }

    pub(super) fn equivalent(&self, other: &Self) -> bool {
        self.names.same_type(&self.ty, &other.names, &other.ty)
    }

    /// Match a generic reference parameter against the existing storage.
    /// Repeated T in one type must denote one type, even through aliases.
    /// Dynamic positions can borrow stronger checks from the owner.
    pub(super) fn accepts_storage(&self, known: &Self) -> bool {
        self.names
            .match_type(&self.ty, &known.names, &known.ty, &mut Some(HashMap::new()))
    }

    pub(super) fn can_refine_to(&self, next: &Self) -> bool {
        self.accepts_storage(next) || self.combined_storage(next).is_some()
    }

    // Two partial annotations can specify different positions. For example,
    // a dict<str, any> borrowed as &dict<any, int> must keep both checks.
    // Use the same matcher for the result so repeated generic parameters
    // and nominal declarations in either scope remain authoritative.
    pub(super) fn combined_storage(&self, next: &Self) -> Option<Self> {
        fn fill(known: &Type, requested: &mut Type) {
            match (known, requested) {
                (a, b @ (Type::Any | Type::Generic(_))) if *a != Type::Any => *b = a.clone(),
                (Type::Array(a), Type::Array(b))
                | (Type::Ref(a), Type::Ref(b))
                | (Type::Iterator(a), Type::Iterator(b)) => fill(a, b),
                (Type::Dict(k, v), Type::Dict(x, y)) => {
                    fill(k, x);
                    fill(v, y);
                }
                (Type::Tuple(a), Type::Tuple(b))
                | (Type::Union(a), Type::Union(b))
                | (Type::Applied(_, a), Type::Applied(_, b)) => {
                    for (x, y) in a.iter().zip(b) {
                        fill(x, y);
                    }
                }
                (
                    Type::Function {
                        params: a,
                        result: x,
                    },
                    Type::Function {
                        params: b,
                        result: y,
                    },
                ) => {
                    for ((_, p), (_, q)) in a.iter().zip(b) {
                        fill(p, q);
                    }
                    fill(x, y);
                }
                _ => (),
            }
        }
        if !self.can_refine() || !next.can_refine() {
            return None;
        }
        let mut both = next.clone();
        fill(&self.ty, &mut both.ty);
        both.names.extend(&self.names);
        (self.accepts_storage(&both) && next.accepts_storage(&both)).then_some(both)
    }

    pub(super) fn can_refine(&self) -> bool {
        fn dynamic(ty: &Type) -> bool {
            match ty {
                Type::Any | Type::Generic(_) => true,
                Type::Array(t) | Type::Iterator(t) | Type::Ref(t) => dynamic(t),
                Type::Dict(k, v) => dynamic(k) || dynamic(v),
                Type::Tuple(fields) | Type::Applied(_, fields) | Type::Union(fields) => {
                    fields.iter().any(dynamic)
                }
                Type::Function { params, result } => {
                    dynamic(result) || params.iter().any(|(_, ty)| dynamic(ty))
                }
                _ => false,
            }
        }
        dynamic(&self.ty)
    }
}

impl Names {
    // A signature can mention several unrelated types. Only compare names
    // actually used by the type argument, allowing aliases of the same owner.
    pub(super) fn same_type(&self, left: &Type, other: &Self, right: &Type) -> bool {
        self.match_type(left, other, right, &mut None)
    }

    fn match_type(
        &self,
        left: &Type,
        other: &Self,
        right: &Type,
        bindings: &mut Option<HashMap<String, Type>>,
    ) -> bool {
        if bindings.is_some() && *left == Type::Any {
            return true;
        }
        if let Type::Generic(name) = left
            && let Some(map) = bindings
        {
            if let Some(prior) = map.get(name) {
                return other.same_type(prior, other, right);
            }
            map.insert(name.clone(), right.clone());
            return true;
        }
        let same_owner = |a: &str, b: &str| match (self.get(a), other.get(b)) {
            (Some(a), Some(b)) => a == b,
            (None, None) => a == b,
            _ => false,
        };
        let mut same_arguments = |a: &[Type], b: &[Type]| {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(x, y)| self.match_type(x, other, y, bindings))
        };
        match (left, right) {
            (Type::Named(a), Type::Named(b)) => same_owner(a, b),
            (Type::Applied(a, x), Type::Applied(b, y)) => same_owner(a, b) && same_arguments(x, y),
            (Type::Array(x), Type::Array(y))
            | (Type::Ref(x), Type::Ref(y))
            | (Type::Iterator(x), Type::Iterator(y)) => self.match_type(x, other, y, bindings),
            (Type::Dict(ak, av), Type::Dict(bk, bv)) => {
                self.match_type(ak, other, bk, bindings) && self.match_type(av, other, bv, bindings)
            }
            (Type::Tuple(x), Type::Tuple(y)) | (Type::Union(x), Type::Union(y)) => {
                same_arguments(x, y)
            }
            (
                Type::Function {
                    params: x,
                    result: a,
                },
                Type::Function {
                    params: y,
                    result: b,
                },
            ) => {
                x.len() == y.len()
                    && x.iter()
                        .zip(y)
                        .all(|((_, t), (_, u))| self.match_type(t, other, u, bindings))
                    && self.match_type(a, other, b, bindings)
            }
            _ => left == right,
        }
    }
}

impl Session {
    /// A concrete annotation closes over a class's type parameters after init.
    /// Revalidate defaults and field values before committing any conversions.
    /// All aliases to the same mutable instance keep the same specialization.
    pub(super) fn specialize(
        &self,
        instance: &Rc<RefCell<Instance>>,
        name: &str,
        args: &[Type],
        names: &Names,
    ) -> Result<(), String> {
        let class = instance.borrow().class.clone();
        if !matches!(names.get(name),Some(Identity::Class(owner)) if owner.as_ptr()==Rc::as_ptr(&class))
        {
            return Ok(());
        }
        if class.parameters.len() != args.len() {
            return Err(format!(
                "expected {} type arguments for {}",
                class.parameters.len(),
                name
            ));
        }
        if args
            .iter()
            .any(|arg| matches!(arg, Type::Any | Type::Generic(_)))
        {
            return Ok(());
        }
        let mut parameters = HashMap::new();
        for (param, arg) in class.parameters.iter().zip(args) {
            let hint = names.hint(arg);
            if let Some(previous) = instance.borrow().parameters.get(param)
                && !previous.equivalent(&hint)
            {
                return Err(format!(
                    "expected {}<{}>, found {}<{}>",
                    name, arg, class.name, previous.ty
                ));
            }
            parameters.insert(param.clone(), hint);
        }
        if !instance.borrow().parameters.is_empty() {
            return Ok(());
        }
        let scope = Env::new(Some(class.env.clone()));
        scope.0.borrow_mut().parameters = parameters.clone();
        // Mark the type before walking self-referential fields.
        instance.borrow_mut().parameters = parameters;
        let mut staged = Vec::new();
        for field in &class.fields {
            let Some(ty) = &field.annotation else {
                continue;
            };
            let hint = Hint::resolve(ty.clone(), &scope);
            if hint.ty == *ty {
                continue;
            }
            let Some(cell) = instance.borrow().fields.get(&field.name).cloned() else {
                continue;
            };
            let value = cell.borrow().value.clone();
            let value = match self.narrow(Some(&hint), value) {
                Ok(value) => value,
                Err(message) => {
                    instance.borrow_mut().parameters.clear();
                    return Err(format!("field {}.{}: {message}", class.name, field.name));
                }
            };
            staged.push((cell, hint, value));
        }
        for (cell, hint, value) in staged {
            let mut binding = cell.borrow_mut();
            binding.annotation = Some(hint);
            let old = std::mem::replace(&mut binding.value, value);
            drop(binding);
            drop(old);
        }
        // A failed narrowing above leaves the observer armed. On success
        // release all borrows and disarm before allowing host reentry.
        let notify = instance.borrow_mut().on_specialize.take();
        if let Some(notify) = notify {
            notify(&Value::Instance(instance.clone()))?;
        }
        Ok(())
    }
}
