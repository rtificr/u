//! Inferred storage keeps call conventions that a positional fn annotation
//! cannot express. Prefer an actual declaration when available. Otherwise the
//! checker's entry at the expression span describes all possible callees.
use super::*;
use u_syntax::{ParameterKind::*, ParameterSpec};
use u_types::StoredCallable;

#[derive(Clone, Debug)]
pub(super) struct Stored {
    pub label: String,
    pub params: Vec<Parameter>,
    /// Let the checker instantiate generic or alternative results at the
    /// actual call site rather than reporting a placeholder as its type.
    pub checked_result: bool,
}

pub(crate) enum AliasShape {
    Parameters(Vec<Parameter>),
    Declaration(Id, Option<Receiver>),
}

fn spec(c: &StoredCallable, i: usize) -> ParameterSpec {
    c.parameter_specs().get(i).copied().unwrap_or_default()
}

impl Stored {
    /// A mutable array or dict can yield any of its entries, even at a
    /// literal index. Only offer a label or a default accepted by every
    /// candidate. Positional slots with different names lose their labels.
    fn common(choices: &[&StoredCallable]) -> Option<Self> {
        let first = *choices.first()?;
        let Type::Function { params, result } = first.signature() else {
            return None;
        };
        let generics = first.type_parameters();
        if params.len() > 64 || generics.len() > 64 {
            return None;
        }
        let mut shared = params
            .iter()
            .enumerate()
            .map(|(i, (name, _))| (name.as_str(), spec(first, i)))
            .collect::<Vec<_>>();
        let mut returns = vec![result.to_string()];
        for c in &choices[1..] {
            let Type::Function {
                params: other,
                result: output,
            } = c.signature()
            else {
                return None;
            };
            if c.type_parameters() != generics || other.len() != params.len() {
                return None;
            }
            for (i, ((name, current), (label, ty))) in shared.iter_mut().zip(other).enumerate() {
                if params[i].1 != *ty {
                    return None;
                }
                let next = spec(c, i);
                current.optional &= next.optional;
                match (current.kind, next.kind) {
                    (PositionalOnly | PositionalOrNamed, PositionalOnly | PositionalOrNamed) => {
                        if *name != label || next.kind == PositionalOnly {
                            current.kind = PositionalOnly;
                        }
                        if *name != label {
                            *name = "";
                        }
                    }
                    (PositionalOrNamed, KeywordOnly) | (KeywordOnly, PositionalOrNamed)
                        if *name == label =>
                    {
                        current.kind = KeywordOnly;
                    }
                    (a, b) if a == b && *name == label => (),
                    _ => return None,
                }
            }
            let output = output.to_string();
            if !returns.contains(&output) {
                returns.push(output);
            }
        }
        // '/' marks a whole prefix of positional-only arguments. If one
        // label disagrees, earlier arguments must also be given by position.
        if let Some(last) = shared.iter().rposition(|(_, s)| s.kind == PositionalOnly) {
            for (_, s) in &mut shared[..=last] {
                s.kind = PositionalOnly;
            }
        }
        let params = params
            .iter()
            .zip(shared)
            .map(|((_, ty), (name, spec))| {
                if name.is_empty() {
                    Parameter {
                        name: String::new(),
                        label: format!("{ty}{}", if spec.optional { " = ..." } else { "" }),
                        kind: PositionalOnly,
                    }
                } else {
                    Parameter::named(name, &ty.to_string(), spec)
                }
            })
            .collect::<Vec<_>>();
        let generic = if generics.is_empty() {
            String::new()
        } else {
            format!("<{}>", generics.join(", "))
        };
        let label = format!(
            "fn{generic}({}) -> {}",
            Parameter::list(&params),
            returns.join(" | ")
        );
        (label.len() <= 4096).then_some(Self {
            label,
            params,
            checked_result: !generics.is_empty() || returns.len() > 1,
        })
    }
}

impl Query<'_> {
    /// The tooling contract strips private declaration IDs. Re-read the
    /// annotations in each candidate's defining scope so a local namesake
    /// cannot capture an imported result or nested callback input.
    fn declared_slots(&self, value: &Ty) -> Option<Vec<Option<Ty>>> {
        if value.stored.is_some() {
            return Some(value.args.iter().cloned().map(Some).collect());
        }
        let id = value.callable.as_ref()?;
        let symbol = self.server.symbol(id);
        if !symbol.kind.is_function() || id.0.starts_with("python://") {
            return None;
        }
        let recv = value.receiver.as_ref();
        let bindings = recv.map(|r| self.bindings(r)).unwrap_or_default();
        let params = symbol.params.get(self.skip_receiver(id, recv)..)?;
        if params.len() > 64 {
            return None;
        }
        let mut slots = params
            .iter()
            .map(|p| self.annotated(id, annotation(p), &bindings))
            .collect::<Vec<_>>();
        slots.push(
            symbol
                .ty
                .as_deref()
                .and_then(|ty| self.annotated(id, ty, &bindings)),
        );
        Some(slots)
    }

    pub(super) fn stored_origins(&mut self, uri: &str, mut value: Ty, items: &[Span]) -> Ty {
        if value.stored.is_none() || items.len() > 16 {
            return value;
        }
        let mut shared: Option<Vec<Option<Ty>>> = None;
        for span in items {
            let Some(candidate) = self.expr(uri, span) else {
                return value;
            };
            if candidate.name == "never" {
                continue;
            }
            let Some(slots) = self.declared_slots(&candidate) else {
                return value;
            };
            if slots.len() != value.args.len() {
                return value;
            }
            if let Some(common) = &mut shared {
                for (slot, rhs) in common.iter_mut().zip(slots) {
                    if let Some(lhs) = slot
                        && rhs.as_ref().is_none_or(|r| !Value::same_type(lhs, r))
                    {
                        *slot = None;
                    }
                }
            } else {
                shared = Some(slots);
            }
        }
        if let Some(shared) = shared {
            for (slot, source) in Rc::make_mut(&mut value).args.iter_mut().zip(shared) {
                if let Some(ty) = source {
                    *slot = ty;
                }
            }
        }
        value
    }

    pub(super) fn stored_type(
        &self,
        uri: &str,
        at: usize,
        choices: &[Type],
        depth: u8,
    ) -> Option<Ty> {
        if choices.len() > 16 || depth >= 12 {
            return None;
        }
        let callables = choices
            .iter()
            .map(|ty| match ty {
                Type::Callable(c) if c.has_explicit_parameters() => Some(c.as_ref()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        let Some(form) = Stored::common(&callables) else {
            // Incompatible labels do not identify a safe callable signature.
            // Show each alternative on hover without suggesting either name.
            if callables.len() < 2 {
                return None;
            }
            let mut labels = Vec::new();
            let mut size = 0;
            for callable in callables {
                let label = Stored::common(&[callable])?.label;
                size += label.len();
                if size > 4096 {
                    return None;
                }
                if !labels.contains(&label) {
                    labels.push(label);
                }
            }
            return Some(Value::new(&labels.join(" | "), None, vec![]));
        };
        let mut ty = self.checked_type(uri, at, callables[0].signature(), depth + 1)?;
        Rc::make_mut(&mut ty).stored = Some(Rc::new(form));
        Some(ty)
    }
}

impl Server {
    /// Completing a bound variable should insert a call only for an actual
    /// callable, never for the whole array, dict or tuple containing it.
    pub(crate) fn alias_shape(&self, id: &Id, offset: usize) -> Option<AliasShape> {
        let mut q = Query::new(self);
        let value = q.value(id.clone(), offset, None)?;
        if value.references != 0 {
            return None;
        }
        if let Some(adapter) = &value.adapter {
            return Some(AliasShape::Parameters(adapter.params.clone()));
        }
        if value.callable.as_ref() == Some(id) {
            return None;
        }
        if let Some(stored) = &value.stored {
            return Some(AliasShape::Parameters(stored.params.clone()));
        }
        let target = q.callable_id(&value)?;
        if &target == id || !self.symbol(&target).kind.is_function() {
            return None;
        }
        let receiver = value.receiver.as_ref().and_then(|recv| {
            Some(Receiver {
                symbol: recv.symbol.clone()?,
                class: recv.is_class(),
                reference: recv.references != 0,
                projected: None,
                bindings: q.bindings(recv),
            })
        });
        Some(AliasShape::Declaration(target, receiver))
    }
}
