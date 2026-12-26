//! Positional stream operations share one inference path for direct calls,
//! aliases and first-class callback projections. Inputs are checked once.
use super::*;
use arguments::{Argument, Origin};
use u_syntax::Spread;

impl Policy {
    pub(super) fn stream(self) -> bool {
        matches!(self, Self::Map | Self::Filter | Self::Next | Self::Iter)
    }
}

impl Binding {
    pub(super) fn stream_signature(policy: Policy) -> Self {
        // Real source operands use the iteration protocol, not nominal
        // Iterable<T> coercions. Keep the binder in charge of option names.
        let (first, second) = match policy {
            Policy::Map => ("function", "items"),
            Policy::Filter => ("predicate", "items"),
            Policy::Iter => ("items", "sentinel"),
            Policy::Next => ("iterator", "fallback"),
            _ => unreachable!(),
        };
        let mut params = vec![(first.into(), Type::Any), (second.into(), Type::Any)];
        let positional = ParameterSpec {
            kind: ParameterKind::PositionalOnly,
            optional: false,
        };
        let mut specs = vec![positional; 2];
        if policy == Policy::Map {
            params.extend([
                ("iterables".into(), Type::Any),
                ("strict".into(), Type::Bool),
            ]);
            specs.extend([
                ParameterSpec {
                    kind: ParameterKind::VarPositional,
                    optional: false,
                },
                ParameterSpec {
                    kind: ParameterKind::KeywordOnly,
                    optional: true,
                },
            ]);
        } else if matches!(policy, Policy::Next | Policy::Iter) {
            specs[1].optional = true;
        }
        let result = if policy == Policy::Next {
            Type::Any
        } else {
            iter(Type::Any)
        };
        let mut signature = Self::function(params, result, &[], policy);
        signature.param_specs = specs;
        signature
    }
}

fn iter(item: Type) -> Type {
    Type::Iterator(Box::new(item))
}

#[derive(Clone, Copy)]
struct Operand<'a> {
    value: Option<&'a Binding>,
    index: usize,
    open: bool,
}

impl<'a> Operand<'a> {
    fn ty(self) -> &'a Type {
        self.value.map_or(&Type::Any, |value| &value.ty)
    }
    fn unknown() -> Self {
        Self {
            value: None,
            index: 0,
            open: false,
        }
    }
}

fn operands(args: &[Argument]) -> Vec<Operand<'_>> {
    args.iter()
        .enumerate()
        .filter_map(|(index, arg)| {
            let open = arg.origin == Origin::Open(Spread::Positional);
            (open || arg.positional()).then_some(Operand {
                value: Some(&arg.value),
                index,
                open,
            })
        })
        .collect()
}

// A successful call to a fixed-arity callback tells us the width of a
// single open spread. Multiple spreads leave only the ends unambiguous.
fn fill<'a>(args: &[Operand<'a>], width: usize) -> Option<Vec<Operand<'a>>> {
    let fixed = args.iter().filter(|arg| !arg.open).count();
    let missing = width.checked_sub(fixed)?;
    if missing == 0 {
        return Some(args.iter().copied().filter(|arg| !arg.open).collect());
    }
    let first = args.iter().position(|arg| arg.open)?;
    let last = args.iter().rposition(|arg| arg.open)?;
    let mut slots = args[..first].to_vec();
    let shared = if first == last && !matches!(args[first].ty(), Type::Union(_)) {
        Operand {
            open: false,
            ..args[first]
        }
    } else {
        Operand::unknown()
    };
    let suffix = &args[last + 1..];
    slots.resize(width - suffix.len(), shared);
    slots.extend_from_slice(suffix);
    Some(slots)
}

// A small union of generic callbacks can instantiate a large result in
// each branch. Bound the accumulated output as well as each substitution.
fn branch_items(items: impl IntoIterator<Item = Option<Type>>) -> Option<Type> {
    let mut joined = Type::Never;
    for item in items {
        joined = joined.join(item?);
        if !joined.within_limits() {
            return Some(Type::TooComplex);
        }
    }
    Some(joined)
}

impl Checker<'_> {
    pub(super) fn stream_hint(
        &self,
        policy: Policy,
        args: &[Argument],
        width: usize,
    ) -> Option<Type> {
        let args = operands(args);
        let (function, sources) = args.split_first()?;
        if function.index != 0
            || function.open
            || width == 0
            || policy == Policy::Filter && width != 1
        {
            return None;
        }
        self.stream_inputs(&fill(sources, width)?)
    }

    fn stream_inputs(&self, sources: &[Operand<'_>]) -> Option<Type> {
        let mut inputs = Vec::new();
        let mut budget = model::TYPE_NODE_LIMIT - 2;
        for source in sources {
            let item = self.iteration_type(source.ty())?;
            if !item.fits_child(&mut budget) {
                return None;
            }
            inputs.push((String::new(), item));
        }
        Some(Type::Function {
            params: inputs,
            result: Box::new(Type::Any),
        })
    }

    fn cursor_item(&self, ty: &Type) -> Option<Type> {
        match ty {
            Type::Iterator(item) => Some(*item.clone()),
            Type::Any | Type::Never => Some(ty.clone()),
            Type::Union(choices) => choices.iter().try_fold(Type::Never, |items, choice| {
                self.cursor_item(choice).map(|item| items.join(item))
            }),
            _ if self.foreign_instance(ty) => Some(Type::Any),
            _ => self.implementation(ty, "Iterator")?.into_iter().next(),
        }
    }

    // Use the ordinary callback rules for defaults, keyword-only arguments,
    // variadics, inferred generics and nominal callable objects.
    pub(super) fn stream_apply(
        &self,
        value: &Binding,
        expected: &Type,
        predicate: bool,
    ) -> Option<Type> {
        if let Some(choices) = &value.call_choices {
            return branch_items(
                choices
                    .iter()
                    .map(|choice| self.stream_apply(choice, expected, predicate)),
            );
        }
        match &value.ty {
            Type::Any | Type::Never => return Some(value.ty.clone()),
            Type::Unit if predicate => return Some(Type::Unit),
            Type::Union(choices) => {
                let mut choice = value.clone();
                return branch_items(choices.iter().map(|ty| {
                    choice.ty = ty.clone();
                    self.stream_apply(&choice, expected, predicate)
                }));
            }
            Type::Object(id)
                if self.shapes[id].foreign && !self.shapes[id].methods.contains_key("init") =>
            {
                return Some(Type::named(
                    id,
                    vec![Type::Any; self.shapes[id].generics.len()],
                ));
            }
            ty if self.foreign_instance(ty) => return Some(Type::Any),
            _ => {}
        }
        if value.policy == Policy::Len
            && let Type::Function { params, .. } = expected
            && let [(_, item)] = params.as_slice()
            && !self.has_length(item)
        {
            return None;
        }
        let projected = self.project_callback(expected, value)?;
        if projected.ty == Type::TooComplex {
            return Some(Type::TooComplex);
        }
        if projected.policy == Policy::Fields || !self.assignable(expected, &projected.ty) {
            return None;
        }
        match projected.ty {
            Type::Function { result, .. } => Some(*result),
            Type::Any => Some(Type::Any),
            _ => None,
        }
    }

    // An open spread may shift a trailing fixed input onto an optional
    // parameter. Check all feasible positional widths before rejecting the
    // callback. Repeated varargs beyond the fixed slots add no new positions.
    fn map_widths(&self, function: &Binding, sources: &[Operand<'_>]) -> (usize, usize) {
        let fixed = sources.iter().filter(|item| !item.open).count();
        let minimum = fixed.max(1);
        let bound = self.callable(&function.ty);
        let callable = bound.as_ref().unwrap_or(function);
        let Type::Function { params, .. } = &callable.ty else {
            return (minimum, minimum);
        };
        if callable.param_specs.is_empty() {
            let (min, max) = match callable.policy {
                Policy::Range => (1, 3),
                Policy::DictGet | Policy::Assert | Policy::Scalar(ScalarBuiltin::Int) => (1, 2),
                _ => (params.len(), params.len()),
            };
            return (minimum.max(min), minimum.max(max));
        }
        let mut required = 0;
        let mut maximum = 0;
        for spec in &callable.param_specs {
            match spec.kind {
                ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed => {
                    maximum += 1;
                    required += usize::from(!spec.optional);
                }
                ParameterKind::VarPositional => maximum += fixed + 1,
                _ => {}
            }
        }
        (minimum.max(required), minimum.max(maximum))
    }

    fn map_item(&self, callback: &Binding, sources: &[Operand<'_>]) -> Option<Type> {
        if !sources.iter().any(|item| item.open) {
            let Some(hint) = self.stream_inputs(sources) else {
                return Some(Type::TooComplex);
            };
            return self.stream_apply(callback, &hint, false);
        }
        let (min, max) = self.map_widths(callback, sources);
        if callback.policy == Policy::Zip {
            return Some(iter(Type::Any));
        }
        // Do not expand a long optional parameter list into a quadratic
        // search. The runtime still validates the actual width.
        if max - min > 32 {
            return Some(Type::Any);
        }
        let mut answer: Option<Type> = None;
        for width in min..=max {
            let slots = fill(sources, width)?;
            let Some(hint) = self.stream_inputs(&slots) else {
                return Some(Type::TooComplex);
            };
            if let Some(item) = self.stream_apply(callback, &hint, false) {
                let output = match answer {
                    Some(previous) => previous.join(item),
                    None => item,
                };
                if !output.within_limits() {
                    return Some(Type::TooComplex);
                }
                answer = Some(output);
            }
        }
        answer
    }

    fn possible_callable(&self, ty: &Type) -> bool {
        match ty {
            Type::Any | Type::Function { .. } => true,
            Type::Union(choices) => choices.iter().any(|item| self.possible_callable(item)),
            _ => self.foreign_instance(ty) || self.callable(ty).is_some(),
        }
    }

    fn stream_output(
        &self,
        policy: Policy,
        args: &[Operand<'_>],
        mut error: impl FnMut(usize, &str),
    ) -> Type {
        let fixed = args.iter().filter(|arg| !arg.open).count();
        let open = args.len() != fixed;
        let Some(&first) = args.first() else {
            return Type::Any;
        };
        match policy {
            Policy::Iter | Policy::Next => {
                let unary = fill(args, 1);
                let binary = fill(args, 2);
                if unary.is_none() && binary.is_none() {
                    // The ordinary argument matcher diagnoses excess operands.
                    return Type::Any;
                }
                if policy == Policy::Next {
                    let mut found = false;
                    let mut result = Type::Never;
                    for inputs in [unary, binary].into_iter().flatten() {
                        if let Some(item) = self.cursor_item(inputs[0].ty()) {
                            found = true;
                            result = result.join(item);
                            if let [_, fallback] = inputs.as_slice() {
                                result = result
                                    .join(fallback.value.map_or(Type::Any, Binding::stored_type));
                            }
                        }
                    }
                    if !found {
                        error(first.index, "next expects an iterator");
                        return Type::Any;
                    }
                    return result;
                }
                let one = unary
                    .as_ref()
                    .and_then(|args| self.iteration_type(args[0].ty()));
                let two = binary.as_ref().and_then(|args| match args[0].value {
                    None => Some(Type::Any),
                    Some(producer) => self.stream_apply(producer, &self.stream_inputs(&[])?, false),
                });
                match (one, two) {
                    (Some(a), Some(b)) => iter(a.join(b)),
                    (Some(item), None) | (None, Some(item)) => iter(item),
                    _ => {
                        if fixed == 1 && !open {
                            error(
                                first.index,
                                &format!("value of type {} is not iterable", first.ty()),
                            );
                        } else {
                            error(
                                first.index,
                                "iter needs a positional callback accepting zero arguments when a sentinel is supplied",
                            );
                        }
                        iter(Type::Any)
                    }
                }
            }
            Policy::Map | Policy::Filter => {
                let filter = policy == Policy::Filter;
                let slots;
                let (callback, sources) = if filter {
                    let Some(pair) = fill(args, 2) else {
                        return iter(Type::Any);
                    };
                    slots = pair;
                    (slots[0], &slots[1..])
                } else {
                    // A non-callable leading spread must be empty on any
                    // successful call. A heterogeneous spread may provide
                    // both the function and its input sequences at runtime.
                    let Some(start) = args
                        .iter()
                        .position(|arg| !arg.open || self.possible_callable(arg.ty()))
                    else {
                        error(first.index, "map expects a positional callback");
                        return iter(Type::Any);
                    };
                    let (callback, sources) = (args[start], &args[start + 1..]);
                    if callback.open
                        && (matches!(callback.ty(), Type::Union(_) | Type::Any)
                            || self.iteration_type(callback.ty()).is_some()
                            || sources.first().is_some_and(|source| {
                                source.open || self.possible_callable(source.ty())
                            }))
                    {
                        let mut first_fixed = true;
                        for item in sources.iter().filter(|item| !item.open) {
                            if self.iteration_type(item.ty()).is_none()
                                && !(first_fixed && self.possible_callable(item.ty()))
                            {
                                error(item.index, "map input is not iterable");
                            }
                            first_fixed = false;
                        }
                        return iter(Type::Any);
                    }
                    if sources.is_empty() && open {
                        error(callback.index, "map expects at least one iterable");
                    }
                    (callback, sources)
                };
                let mut valid = true;
                for item in sources {
                    if self.iteration_type(item.ty()).is_none() {
                        valid = false;
                        error(item.index, "stream input is not iterable");
                    }
                }
                if !valid || sources.is_empty() {
                    return iter(Type::Any);
                }
                if filter {
                    let Some(hint) = self.stream_inputs(sources) else {
                        return Type::TooComplex;
                    };
                    if let Some(predicate) = callback.value {
                        match self.stream_apply(predicate, &hint, true) {
                            Some(Type::TooComplex) => return Type::TooComplex,
                            Some(_) => {}
                            None => error(
                                callback.index,
                                "filter expects () or a positional callback accepting the input element",
                            ),
                        }
                    }
                    let Type::Function { mut params, .. } = hint else {
                        unreachable!()
                    };
                    iter(params.remove(0).1)
                } else {
                    let function = callback.value.expect("known map operand");
                    iter(self.map_item(function, sources).unwrap_or_else(|| {
                        error(
                            callback.index,
                            "map expects a positional callback accepting one element per iterable",
                        );
                        Type::Any
                    }))
                }
            }
            _ => unreachable!(),
        }
    }

    pub(super) fn stream_result(&mut self, policy: Policy, args: &[Argument], span: &Span) -> Type {
        let mut errors = Vec::new();
        let result = self.stream_output(policy, &operands(args), |i, message| {
            if errors.len() < 64 {
                errors.push((i, message.to_owned()));
            }
        });
        for (i, message) in errors {
            self.error(args.get(i).map_or(span, |arg| &arg.span), message);
        }
        result
    }

    pub(super) fn stream_callback(
        &self,
        policy: Policy,
        inputs: &[(String, Type)],
    ) -> Option<Binding> {
        let count = inputs.len();
        let valid = match policy {
            Policy::Iter | Policy::Next => (1..=2).contains(&count),
            Policy::Map => count >= 2,
            Policy::Filter => count == 2,
            _ => false,
        };
        if !valid {
            return None;
        }
        let values: Vec<_> = inputs
            .iter()
            .map(|(_, ty)| Binding::new(ty.clone()))
            .collect();
        let args: Vec<_> = values
            .iter()
            .enumerate()
            .map(|(index, value)| Operand {
                value: Some(value),
                index,
                open: false,
            })
            .collect();
        let mut failed = false;
        let result = self.stream_output(policy, &args, |_, _| failed = true);
        if failed {
            return None;
        }
        let projected = Binding::function(inputs.to_vec(), result, &[], Policy::Positional);
        projected.ty.within_limits().then_some(projected)
    }
}
