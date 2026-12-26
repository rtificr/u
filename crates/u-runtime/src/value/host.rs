//! Non-evaluating queries for foreign hosts. Match declarations by identity
//! even when separate modules use the same name for unrelated types.
use super::*;

/// A declaration whose host operators require a distinct type. Structural
/// capabilities include inherited slots, while `names` lists only methods
/// defined directly on this declaration.
pub struct HostLayer {
    pub id: usize,
    pub names: Vec<&'static str>,
    pub callable: bool,
    pub sized: bool,
    pub read: bool,
    pub write: bool,
    pub iterable: bool,
    pub iterator: bool,
}

impl Function {
    fn positional_key<'a>(
        &'a self,
        index: usize,
        object: Option<&'a Instance>,
    ) -> Option<&'a Type> {
        use u_syntax::ParameterKind;
        if matches!(
            self.specs.get(index)?.kind,
            ParameterKind::KeywordOnly | ParameterKind::VarKeyword
        ) {
            return None;
        }
        let key = &self.params.get(index)?.1;
        Some(match (key, object) {
            (Type::Generic(name), Some(object)) => {
                object.parameters.get(name).map_or(key, |hint| &hint.ty)
            }
            _ => key,
        })
    }

    fn accepts_sequence_index(&self, index: usize, object: Option<&Instance>) -> bool {
        use u_syntax::ParameterKind;
        let Some(key) = self.positional_key(index, object) else {
            return false;
        };
        matches!(key, Type::Int | Type::Float | Type::Any | Type::Generic(_))
            && self.specs[index + 1..].iter().all(|param| {
                param.optional
                    || matches!(
                        param.kind,
                        ParameterKind::VarPositional | ParameterKind::VarKeyword
                    )
            })
    }
}

impl Value {
    /// Names readable through the runtime's ordinary member lookup.
    pub fn host_member_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        match self {
            Self::Instance(instance) => {
                if let Ok(object) = instance.try_borrow() {
                    names.extend(object.fields.keys().cloned());
                    for class in object.class.lineage() {
                        names.extend(class.methods.borrow().keys().cloned());
                    }
                }
            }
            Self::Enum(owner) => {
                names.extend(owner.variants.keys().cloned());
                names.extend(owner.methods.keys().cloned());
            }
            Self::Tag(_, _, disc, owner) => {
                if disc.is_some() {
                    names.push("discriminator".into());
                }
                if let Some(owner) = owner {
                    names.extend(
                        owner
                            .methods
                            .iter()
                            .filter(|(_, method)| method.accepts_enum_receiver(owner))
                            .map(|(name, _)| name.clone()),
                    );
                }
            }
            Self::Iterator(_) => names.push("next".into()),
            _ => {}
        }
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Find explicitly declared host operations, grouped by owning class
    /// from base to derived. The opaque identities distinguish unrelated
    /// declarations even when they have the same name and methods. A host
    /// can therefore implement reflected operators and inherited hashing
    /// without retaining a U value or exporting a pointer.
    pub fn host_protocols(&self, allowed: &HashSet<&'static str>) -> Vec<HostLayer> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        fn identity(slot: &std::cell::OnceCell<usize>) -> usize {
            static NEXT: AtomicUsize = AtomicUsize::new(1);
            *slot.get_or_init(|| NEXT.fetch_add(1, Ordering::Relaxed))
        }
        let mut result = Vec::new();
        let operation = |name: &String| {
            if name.starts_with("__") {
                allowed.get(name.as_str()).copied()
            } else {
                None
            }
        };
        match self {
            Self::Instance(instance) => {
                let Ok(object) = instance.try_borrow() else {
                    return result;
                };
                let mut visit = |class: &Class| {
                    let mut names: Vec<_> = class
                        .methods
                        .borrow()
                        .keys()
                        .filter_map(operation)
                        .collect();
                    if !names.is_empty() || !result.is_empty() {
                        names.sort_unstable();
                        let has = |name: &str| {
                            class
                                .lineage()
                                .any(|c| c.methods.borrow().contains_key(name))
                        };
                        result.push(HostLayer {
                            id: identity(&class.host_id),
                            names,
                            callable: class.is_callable(),
                            sized: has("__len__"),
                            read: has("__getitem__"),
                            write: has("__setitem__"),
                            iterable: has("__iter__") || class.implements("Iterable"),
                            iterator: class.implements("Iterator"),
                        });
                    }
                };
                if object.class.parent.is_some() {
                    let classes: Vec<_> = object.class.lineage().collect();
                    classes.into_iter().rev().for_each(visit);
                } else {
                    visit(&object.class);
                }
            }
            Self::Tag(_, _, _, Some(owner)) => {
                let mut names: Vec<_> = owner
                    .methods
                    .iter()
                    .filter_map(|(name, f)| {
                        let name = operation(name)?;
                        f.accepts_enum_receiver(owner).then_some(name)
                    })
                    .collect();
                if !names.is_empty() {
                    names.sort_unstable();
                    result.push(HostLayer {
                        id: identity(&owner.host_id),
                        names,
                        callable: false,
                        sized: self.host_has_method("__len__"),
                        read: self.host_has_method("__getitem__"),
                        write: self.host_has_method("__setitem__"),
                        iterable: self.host_has_method("__iter__"),
                        iterator: false,
                    });
                }
            }
            _ => {}
        }
        result
    }

    /// Check for a declared instance method without evaluating a field or
    /// allocating a bound function when selecting host protocol slots.
    pub fn host_has_method(&self, name: &str) -> bool {
        match self {
            Self::Instance(instance) => instance.try_borrow().is_ok_and(|object| {
                object
                    .class
                    .lineage()
                    .any(|class| class.methods.borrow().contains_key(name))
            }),
            Self::Tag(_, _, _, Some(owner)) => owner
                .methods
                .get(name)
                .is_some_and(|method| method.accepts_enum_receiver(owner)),
            _ => false,
        }
    }

    /// A host may synthesize sequence iteration by supplying successive
    /// integers. A mapping taking, for example, string keys cannot do this.
    pub fn host_accepts_integer_subscript(&self) -> bool {
        match self {
            Self::Instance(instance) => instance.try_borrow().is_ok_and(|object| {
                object
                    .class
                    .lookup("__getitem__")
                    .is_some_and(|(method, _)| method.accepts_sequence_index(0, Some(&object)))
            }),
            Self::Tag(_, _, _, Some(owner)) => {
                owner.methods.get("__getitem__").is_some_and(|method| {
                    method.accepts_enum_receiver(owner) && method.accepts_sequence_index(1, None)
                })
            }
            _ => false,
        }
    }

    /// Register a one-shot notification only for an unresolved class key.
    /// A method-local type parameter can vary by call and never specializes.
    pub fn host_watch_subscript(&self, notify: fn(&Value) -> Result<(), String>) -> bool {
        let Self::Instance(instance) = self else {
            return false;
        };
        let Ok(mut object) = instance.try_borrow_mut() else {
            return false;
        };
        if !object.parameters.is_empty() {
            return false;
        }
        let Some((method, _)) = object.class.lookup("__getitem__") else {
            return false;
        };
        let Some(Type::Generic(key)) = method.positional_key(0, None) else {
            return false;
        };
        if !object.class.parameters.contains(key) {
            return false;
        }
        object.on_specialize = Some(notify);
        true
    }

    /// Inspect the effective key of a bound method without allocating a
    /// signature. A generic class may have acquired a contract since export.
    pub fn host_bound_key_is_int(&self) -> bool {
        match self {
            Self::BoundMethod(instance, method, _) => instance.try_borrow().is_ok_and(|object| {
                matches!(method.positional_key(0, Some(&object)), Some(Type::Int))
            }),
            Self::BoundEnumMethod(receiver, method) if matches!(**receiver, Self::Tag(..)) => {
                matches!(method.positional_key(1, None), Some(Type::Int))
            }
            _ => false,
        }
    }

    /// If a bound deletion operator consumes an integer key, report the
    /// first accepted label and whether more positional keys use that type.
    pub fn host_delete_key(&self) -> Option<(Option<&str>, bool)> {
        use u_syntax::ParameterKind;
        let (method, skip) = match self {
            Self::BoundMethod(_, method, _) => (method, 0),
            Self::BoundEnumMethod(value, method) if matches!(**value, Self::Tag(..)) => (method, 1),
            _ => return None,
        };
        if method.name != "__delitem__" || !self.host_bound_key_is_int() {
            return None;
        }
        let kind = method.specs.get(skip)?.kind;
        let label =
            (kind == ParameterKind::PositionalOrNamed).then(|| method.params[skip].0.as_str());
        Some((label, kind == ParameterKind::VarPositional))
    }

    /// Read the declared type without inspecting values or running user code.
    pub fn host_type_name(&self) -> Option<String> {
        match self {
            Self::Class(class) => Some(class.name.clone()),
            Self::Instance(obj) => Some(obj.try_borrow().ok()?.class.name.clone()),
            Self::Interface(interface) => Some(interface.name.clone()),
            Self::Enum(owner) | Self::Tag(_, _, _, Some(owner)) => Some(owner.name.clone()),
            _ => None,
        }
    }

    /// For inherited methods the qualifier is the declaring class.
    pub fn host_qualified_name(&self) -> Option<String> {
        match self {
            Self::UnboundMethod(owner, method) => Some(format!("{}.{method}", owner.name())),
            Self::BoundMethod(_, method, class) => Some(format!("{}.{}", class.name, method.name)),
            Self::BoundEnumMethod(receiver, method) => {
                Some(format!("{}.{}", receiver.host_type_name()?, method.name))
            }
            Self::TagConstructor(name, _, _, owner) => Some(format!("{}.{name}", owner.name)),
            _ => None,
        }
    }

    /// Determine nominal membership without falling back to spelling.
    pub fn host_instance_check(&self, candidate: &Value) -> bool {
        match (self, candidate) {
            (Self::Class(expected), Self::Instance(obj)) => obj.try_borrow().is_ok_and(|obj| {
                obj.class
                    .lineage()
                    .any(|class| std::ptr::eq(class, expected.as_ref()))
            }),
            (Self::Interface(expected), Self::Instance(obj)) => obj
                .try_borrow()
                .is_ok_and(|obj| obj.class.implements_declaration(Rc::as_ptr(expected))),
            (Self::Enum(expected), Self::Tag(_, _, _, Some(actual))) => {
                Rc::ptr_eq(actual, expected)
            }
            _ => false,
        }
    }

    /// Index of a singleton value or constructor within its owning enum.
    /// Two constructed payloads never share a handle by variant alone.
    pub fn host_variant_index(&self) -> Option<usize> {
        match self {
            Self::TagConstructor(name, _, _, owner) => owner.variants.get_index_of(name),
            Self::Tag(name, _, _, Some(owner)) => {
                let (index, _, (kind, _)) = owner.variants.get_full(name)?;
                matches!(kind, VariantConstructor::Unit).then_some(index)
            }
            _ => None,
        }
    }

    /// Variant payloads accept either positional or named fields, as
    /// enforced by the runtime when constructing the value.
    pub fn host_callable_signature(&self) -> Option<CallableSignature> {
        use u_syntax::{ParameterKind, ParameterSpec};
        let Self::TagConstructor(name, variant, _, owner) = self else {
            return self.callable_signature();
        };
        let (kind, params): (_, Vec<_>) = match variant {
            VariantConstructor::Fields(fields) => (
                ParameterKind::KeywordOnly,
                fields
                    .iter()
                    .map(|(name, ty)| (name.clone(), ty.to_string(), false))
                    .collect(),
            ),
            VariantConstructor::Tuple(fields) => (
                ParameterKind::PositionalOnly,
                fields
                    .iter()
                    .map(|ty| (String::new(), ty.to_string(), false))
                    .collect(),
            ),
            VariantConstructor::Unit => return None,
        };
        Some(CallableSignature {
            name: name.clone(),
            specs: vec![
                ParameterSpec {
                    kind,
                    optional: false
                };
                params.len()
            ],
            params,
            return_type: Some(owner.name.clone()),
        })
    }
}
