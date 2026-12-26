//! Evaluate each argument once, retaining precise slots for literal expansions.
//! An open expansion represents zero or more values of the indicated type.
use super::*;
use patterns::Part;
use u_syntax::{CallArg, Expr, ExprKind, Spread};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    Direct,
    Expanded,
    Shifted,
    Open(Spread),
}

pub(super) struct Argument {
    pub label: Option<String>,
    pub value: Binding,
    pub span: Span,
    pub origin: Origin,
    pub literal: Literal,
}

/// Facts about a literal argument that would be lost by joining its items.
/// Do not propagate these through mutable bindings or iterator aliases.
#[derive(Clone, Copy, Default)]
pub(super) struct Literal {
    pub nonempty: Option<bool>,
    pub contains_float: bool,
}

impl Literal {
    pub(super) fn of(expr: &Expr, slots: Option<&[Part]>) -> Self {
        let nonempty = match &expr.kind {
            ExprKind::Str(text) => Some(!text.is_empty()),
            ExprKind::Array(items) | ExprKind::Tuple(items) => Some(!items.is_empty()),
            ExprKind::Dict(entries) => Some(!entries.is_empty()),
            _ => None,
        };
        Self {
            nonempty,
            contains_float: slots
                .is_some_and(|items| items.iter().any(|p| p.value.ty == Type::Float)),
        }
    }
}

impl Argument {
    pub fn positional(&self) -> bool {
        self.label.is_none() && !matches!(self.origin, Origin::Open(_))
    }
}

// For an immediate update, a two-slot array literal is as precise as a
// tuple. Keep that projection local to argument matching. The expression
// itself and any mutable aliases retain their normal array type.
fn input_binding(input: Part, update: bool) -> Binding {
    let mut value = input.value;
    if update
        && matches!(value.ty, Type::Array(_) | Type::Tuple(_))
        && let Some(rows) = input.nested
        && rows
            .iter()
            .any(|row| row.nested.is_some() && matches!(row.value.ty, Type::Array(_)))
    {
        let row = |part: Part| match (part.value.into_storage(), part.nested) {
            (Type::Array(_), Some(fields)) => {
                Type::bounded_tuple(fields.into_iter().map(|p| Some(p.value.into_storage())))
                    .unwrap_or(Type::TooComplex)
            }
            (ty, _) => ty,
        };
        value.ty = Type::Array(Box::new(
            rows.into_iter().map(row).fold(Type::Never, Type::join),
        ));
    }
    value
}

impl Checker<'_> {
    pub(super) fn arguments(
        &mut self,
        callee: &Binding,
        args: &[CallArg],
        mut receiver: Option<Argument>,
    ) -> Option<Vec<Argument>> {
        if callee.policy == Policy::StrSplit {
            for arg in args
                .iter()
                .filter(|a| a.name.as_deref() == Some("maxsplit"))
            {
                self.preferred_names.insert(arg.span.clone(), "maxSplit");
            }
        }
        let mut pending = Vec::new();
        let mut pending_sequence = None;
        let mut evaluated = Vec::with_capacity(args.len());
        let callback = match callee.policy {
            Policy::Map => Some("function"),
            Policy::Filter => Some("predicate"),
            _ => None,
        };
        if callback.is_none() {
            evaluated.extend(receiver.take());
        }
        let mut shifted = false;
        let update = callee.policy == Policy::DictUpdate;
        let sum = callee.policy == Policy::Sum
            || callee
                .call_choices
                .as_deref()
                .is_some_and(|choices| choices.iter().any(|choice| choice.policy == Policy::Sum));
        for arg in args {
            let start = evaluated.len();
            if start == 0
                && matches!(callee.policy, Policy::Map | Policy::Filter)
                && arg.spread == Some(Spread::Positional)
                && let ExprKind::Tuple(items) | ExprKind::Array(items) = &arg.value.kind
                && let Some(lambda) = items.first().filter(|expr| lambdas::implicit(expr))
            {
                // A fixed spread can supply both the callback and its inputs.
                // Defer the lambda as for a direct argument, then record the
                // literal's own inferred type once the callback is complete.
                pending.push((start, lambda));
                pending_sequence = Some((&arg.value, items.len()));
                for (i, item) in items.iter().enumerate() {
                    evaluated.push(Argument {
                        label: None,
                        value: if i == 0 {
                            Binding::new(Type::Any)
                        } else {
                            self.expression(item)
                        },
                        span: item.span.clone(),
                        origin: Origin::Expanded,
                        literal: Literal::of(item, None),
                    });
                }
            } else if let Some(spread) = arg.spread {
                self.expand_argument(&mut evaluated, arg, spread, callee);
            } else {
                let input = if lambdas::implicit(&arg.value) {
                    pending.push((start, &arg.value));
                    Binding::new(Type::Any).into()
                } else if (sum && matches!(arg.value.kind, ExprKind::Array(_)))
                    || (update && matches!(arg.value.kind, ExprKind::Array(_) | ExprKind::Tuple(_)))
                {
                    // Check each slot once. A mixed numeric array type alone
                    // cannot prove that the literal contains a float.
                    self.pattern_value(&arg.value, None)
                } else {
                    self.expression(&arg.value).into()
                };
                evaluated.push(Argument {
                    label: arg.name.clone(),
                    literal: Literal::of(&arg.value, input.nested.as_deref()),
                    value: input_binding(input, update),
                    span: arg.span.clone(),
                    origin: Origin::Direct,
                });
            }
            for item in &mut evaluated[start..] {
                if shifted && item.positional() {
                    item.origin = Origin::Shifted;
                }
                shifted |= item.origin == Origin::Open(Spread::Positional);
            }
        }
        // Chained map/filter supply the first source immediately after
        // their callback. Resolve the named spelling before slot matching.
        if let Some(receiver) = receiver {
            let named = evaluated
                .iter()
                .position(|arg| arg.label.as_deref() == callback);
            if let Some(index) = named {
                let mut function = evaluated.remove(index);
                function.label = None;
                evaluated.insert(0, function);
                for (i, _) in &mut pending {
                    if *i == index {
                        *i = 0;
                    } else if *i < index {
                        *i += 1;
                    }
                }
                pending.sort_by_key(|(i, _)| *i);
            }
            if !evaluated.is_empty() {
                evaluated.insert(1, receiver);
                for (i, _) in &mut pending {
                    if *i != 0 {
                        *i += 1;
                    }
                }
            }
        }
        if callee.unbound
            && let Some((first, rest)) = evaluated.split_first_mut()
            && let Some(bound) = self.bind_receiver(callee, &first.value.ty)
        {
            let mut explicit = Vec::new();
            for &(index, expr) in &pending {
                if index == 0 {
                    first.value = self.expression(expr);
                } else {
                    explicit.push((index - 1, expr));
                }
            }
            self.complete_lambdas(&bound, rest, &explicit);
        } else {
            self.complete_lambdas(callee, &mut evaluated, &pending);
        }
        if let Some((expr, len)) = pending_sequence {
            let types = evaluated
                .iter()
                .filter(|arg| arg.origin == Origin::Expanded)
                .take(len)
                .map(|arg| arg.value.stored_type())
                .collect();
            self.complete_sequence(expr, types);
        }
        if let Err((span, message)) = u_syntax::validate_argument_labels(args) {
            self.error(&span, message);
            return None;
        }
        // Also catch duplicates introduced by literal expansions, even when
        // a dynamic callee has no signature to check against.
        let mut labels = HashSet::new();
        for arg in &evaluated {
            if let Some(name) = &arg.label
                && !labels.insert(name)
            {
                self.error(&arg.span, format!("duplicate named argument `{name}`"));
                return None;
            }
        }
        Some(evaluated)
    }

    fn expand_argument(
        &mut self,
        out: &mut Vec<Argument>,
        arg: &CallArg,
        spread: Spread,
        callee: &Binding,
    ) {
        let update = callee.policy == Policy::DictUpdate;
        let mut parts = Vec::new();
        let hint = if spread == Spread::Keyword {
            self.spread_key_hint(callee, out, &arg.value)
        } else {
            None
        };
        let source = self.spread_parts(&arg.value, &mut parts, hint);
        let ty = match (spread, &arg.value.kind) {
            _ if source == Type::Never => Type::Never,
            (Spread::Positional, ExprKind::Array(items) | ExprKind::Tuple(items))
                if source != Type::Unit =>
            {
                out.extend(items.iter().zip(parts).map(|(item, part)| Argument {
                    label: None,
                    literal: Literal::of(item, part.nested.as_deref()),
                    value: input_binding(part, update),
                    span: item.span.clone(),
                    origin: Origin::Expanded,
                }));
                return;
            }
            (Spread::Positional, ExprKind::Binary { .. }) if !parts.is_empty() => {
                out.extend(parts.into_iter().map(|part| Argument {
                    label: None,
                    value: input_binding(part, update),
                    span: arg.span.clone(),
                    origin: Origin::Expanded,
                    literal: Literal::default(),
                }));
                return;
            }
            (Spread::Positional, _) => {
                if let Type::Tuple(items) = source {
                    out.extend(items.into_iter().map(|ty| Argument {
                        label: None,
                        value: Binding::new(ty),
                        span: arg.span.clone(),
                        origin: Origin::Expanded,
                        literal: Literal::default(),
                    }));
                    return;
                }
                self.iter_element(&source, &arg.span)
            }
            (Spread::Keyword, ExprKind::Dict(entries))
                if entries
                    .iter()
                    .all(|(key, _)| matches!(key.kind, ExprKind::Str(_))) =>
            {
                // U dictionaries keep the last value for a repeated key.
                let mut slots = HashMap::new();
                for ((key, item), part) in entries.iter().zip(parts) {
                    let ExprKind::Str(name) = &key.kind else {
                        unreachable!()
                    };
                    let expanded = Argument {
                        label: Some(name.clone()),
                        literal: Literal::of(item, part.nested.as_deref()),
                        value: part.value,
                        span: item.span.clone(),
                        origin: Origin::Expanded,
                    };
                    if let Some(&index) = slots.get(name) {
                        out[index] = expanded;
                    } else {
                        slots.insert(name, out.len());
                        out.push(expanded);
                    }
                }
                return;
            }
            (Spread::Keyword, _) => self.keyword_value(&source, &arg.span),
        };
        out.push(Argument {
            label: None,
            value: Binding::new(ty),
            span: arg.span.clone(),
            origin: Origin::Open(spread),
            literal: Literal::default(),
        });
    }

    fn keyword_value(&mut self, ty: &Type, span: &Span) -> Type {
        match ty {
            Type::Dict(key, item) => {
                if !self.assignable(&Type::Str, key) {
                    self.error(span, "keyword expansion requires string keys");
                }
                *item.clone()
            }
            Type::Union(items) => items.iter().fold(Type::Never, |result, ty| {
                result.join(self.keyword_value(ty, span))
            }),
            Type::Any | Type::Never => ty.clone(),
            _ if self.foreign_instance(ty) => Type::Any,
            _ => {
                self.error(span, "keyword expansion requires a string-keyed mapping");
                Type::Any
            }
        }
    }
}

/// Project an expansion only where its element type is informative. Count
/// the explicit arguments first so a trailing argument after `...items` can
/// still have a known slot, even when the length of items is unknown.
pub(super) fn project_open<'a>(
    params: &[(String, Type)],
    specs: &[ParameterSpec],
    policy: Policy,
    positional_only: bool,
    args: &'a [Argument],
    filled: &mut [bool],
    matches: &mut Vec<(usize, &'a Argument)>,
) {
    use ParameterKind::{
        KeywordOnly, PositionalOnly, PositionalOrNamed, VarKeyword, VarPositional,
    };
    let spec = |i: usize| specs.get(i).copied().unwrap_or_default();
    let required = |i| !spec(i).optional && !matches!(spec(i).kind, VarPositional | VarKeyword);
    let keyword = |i| !positional_only && !matches!(spec(i).kind, PositionalOnly | VarPositional);
    let mut open = args
        .iter()
        .filter(|a| a.origin == Origin::Open(Spread::Positional))
        .count();
    let keywords: Vec<_> = args
        .iter()
        .filter(|a| a.origin == Origin::Open(Spread::Keyword))
        .collect();

    // A positional expansion cannot reach past a slot already filled by
    // name. A positional-only spelling used as a **kwargs key is harmless.
    let names: HashSet<_> = args.iter().filter_map(|a| a.label.as_ref()).collect();
    let end = if policy == Policy::Fields || open == 0 {
        0
    } else {
        params
            .iter()
            .enumerate()
            .position(|(i, (name, _))| {
                matches!(spec(i).kind, KeywordOnly | VarKeyword)
                    || (spec(i).kind == PositionalOrNamed && names.contains(name))
            })
            .unwrap_or(params.len())
    };

    if end > 0 {
        let total = args.iter().filter(|a| a.positional()).count();
        let varargs = specs.iter().position(|s| s.kind == VarPositional);
        let slot = |i: usize| varargs.map_or(i, |stop| i.min(stop));
        let min = (0..end)
            .rev()
            .find(|&i| required(i) && (keywords.is_empty() || !keyword(i)))
            .map_or(0, |i| (i + 1).saturating_sub(total));
        let max = if varargs.is_some_and(|i| i < end) {
            end
        } else {
            end.saturating_sub(total)
        };
        let mut cursor = 0;
        let single = open == 1;
        for arg in args {
            let (start, stop) = match arg.origin {
                Origin::Open(Spread::Positional) => {
                    open -= 1;
                    // One homogeneous input must fit every required slot
                    // that no other value could supply.
                    if single && min > 0 && !matches!(arg.value.ty, Type::Union(_)) {
                        matches.extend((cursor..cursor + min).map(|i| (i, arg)));
                        continue;
                    }
                    (slot(cursor), (cursor + max).min(end))
                }
                Origin::Shifted => {
                    let start = slot(cursor + if open == 0 { min } else { 0 });
                    cursor += 1;
                    (start, (cursor + max).min(end))
                }
                _ => {
                    cursor += usize::from(arg.positional());
                    continue;
                }
            };
            // Otherwise only a contract common to every possible slot is safe.
            if start < stop
                && params[start..stop]
                    .iter()
                    .all(|(_, ty)| ty == &params[start].1)
            {
                matches.push((start, arg));
            }
        }
    }

    if !keywords.is_empty() {
        let eligible: Vec<_> = (0..params.len())
            .filter(|&i| keyword(i) && (!filled[i] || spec(i).kind == VarKeyword))
            .collect();
        if let Some(&first) = eligible.first()
            && eligible.iter().all(|&i| params[i].1 == params[first].1)
        {
            matches.extend(keywords.iter().map(|&arg| (first, arg)));
        } else if let [arg] = keywords.as_slice()
            && !matches!(arg.value.ty, Type::Union(_))
        {
            matches.extend(
                eligible
                    .iter()
                    .copied()
                    .filter(|&i| i >= end && required(i))
                    .map(|i| (i, *arg)),
            );
        }
        for i in eligible {
            filled[i] = true;
        }
    }
    // The runtime will check the exact count and key set.
    filled[..end].fill(true);
}
