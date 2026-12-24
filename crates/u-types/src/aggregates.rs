//! The iteration protocol, rather than a nominal Iterable declaration,
// determines input and result types for both calls and callback projections.
use super::*;
use arguments::{Argument, Literal, Origin};
use ordering::ordered;
use u_syntax::Spread;

impl Policy {
    pub(super) fn reduces(self) -> bool {
        matches!(self, Self::Sum | Self::Predicate)
    }
}

impl Literal {
    /// Unlike an array, a tuple retains every slot in its type even when
    /// the caller sees only a variable or a callback parameter.
    fn with_tuple(self, source: &Type) -> Self {
        match source {
            Type::Tuple(items) => Self {
                nonempty: Some(!items.is_empty()),
                contains_float: items.contains(&Type::Float),
            },
            _ => self,
        }
    }
}

impl Checker<'_> {
    pub(super) fn reduction(
        &mut self,
        policy: Policy,
        args: &[(usize, &Argument)],
        span: &Span,
    ) -> Type {
        let source = args.iter().find(|(i, _)| *i == 0).map(|(_, arg)| *arg);
        let item = source
            .map(|arg| self.iter_element(&arg.value.ty, &arg.span))
            .unwrap_or(Type::Any);
        let facts = source
            .map(|arg| arg.literal.with_tuple(&arg.value.ty))
            .unwrap_or_default();
        // An open expansion may omit the optional start or supply it.
        // When several expansions can fill the slot, each remains possible.
        let mut start = Type::Never;
        for (_, arg) in args.iter().filter(|(i, _)| *i == 1) {
            if matches!(arg.origin, Origin::Open(_)) {
                start = start.join(Type::Int);
            }
            start = start.join(arg.value.ty.clone());
        }
        if start == Type::Never {
            start = Type::Int;
        }
        self.reduction_type(policy, &item, facts, &start)
            .unwrap_or_else(|(i, message)| {
                let site = args.iter().find(|(index, arg)| {
                    *index == i && (i == 0 || self.numeric(&arg.value.ty).is_none())
                });
                self.error(site.map_or(span, |(_, arg)| &arg.span), message);
                Type::Any
            })
    }

    fn reduction_type(
        &self,
        policy: Policy,
        item: &Type,
        facts: Literal,
        start: &Type,
    ) -> Result<Type, (usize, &'static str)> {
        match policy {
            Policy::Sum => {
                let input = self
                    .numeric(item)
                    .ok_or((0, "sum expects numeric elements"))?;
                let initial = self
                    .numeric(start)
                    .ok_or((1, "sum start must be numeric"))?;
                // The accumulator widens only when it actually sees a float.
                // An inferred float binding would convert an integer start
                // even when an iterator returned no items, changing division.
                Ok(if facts.nonempty == Some(false) {
                    start.clone()
                } else if input == Type::Any || initial == Type::Any {
                    Type::Any
                } else if *start == Type::Float
                    || facts.contains_float
                    || (*item == Type::Float && facts.nonempty == Some(true))
                {
                    Type::Float
                } else if input == Type::Int && initial == Type::Int {
                    Type::Int
                } else {
                    Type::Int.join(Type::Float)
                })
            }
            Policy::Predicate if self.condition_item(item) => Ok(Type::Bool),
            Policy::Predicate => Err((0, "any_of and all_of expect bool conditions")),
            _ => unreachable!("reduction policy"),
        }
    }

    fn condition_item(&self, item: &Type) -> bool {
        match item {
            Type::Union(items) => items.iter().all(|ty| self.condition_item(ty)),
            _ => self.foreign_instance(item) || self.assignable(&Type::Bool, item),
        }
    }

    fn numeric(&self, item: &Type) -> Option<Type> {
        match item {
            Type::Int | Type::Float => Some(item.clone()),
            Type::Any | Type::Never => Some(Type::Any),
            Type::Union(items) => items.iter().try_fold(Type::Int, |acc, item| {
                self.numeric(item).map(|ty| promote(acc, ty))
            }),
            _ if self.foreign_instance(item) => Some(Type::Any),
            _ => None,
        }
    }
}

/// A positional spread of unknown width can bind one iterable or multiple
/// candidates. Keep the callback input separate from any empty-input fallback.
struct Extremum {
    item: Type,
    result: Type,
}

impl Extremum {
    fn direct(item: Type) -> Self {
        Self {
            result: item.clone(),
            item,
        }
    }

    fn iterable(item: Type, nonempty: Option<bool>, fallback: Type) -> Self {
        match nonempty {
            Some(true) => Self::direct(item),
            Some(false) => Self {
                item: Type::Any,
                result: fallback,
            },
            None => Self {
                result: item.clone().join(fallback),
                item,
            },
        }
    }

    // Keep the ordinary binder for positional-only operands, keyword-only
    // options, callback coercion and argument expansion at the runtime boundary.
    fn binding(self) -> Binding {
        let params = vec![
            ("items".into(), Type::Any),
            ("others".into(), Type::Any),
            ("key".into(), ordering::key_type(self.item)),
            ("default".into(), Type::Any),
        ];
        let mut binding = Binding::function(params, self.result, &[], Policy::Extremum);
        let keyword = ParameterSpec {
            kind: ParameterKind::KeywordOnly,
            optional: true,
        };
        binding.param_specs = vec![
            ParameterSpec {
                kind: ParameterKind::PositionalOnly,
                optional: false,
            },
            ParameterSpec {
                kind: ParameterKind::VarPositional,
                optional: false,
            },
            keyword,
            keyword,
        ];
        binding
    }
}

/// A successful single-argument call uses the fixed operand if there is
/// one. All open positional spreads must then contribute zero values.
struct OrderingInputs<'a> {
    source: Option<&'a Argument>,
    fallback: Option<&'a Argument>,
    direct: Type,
    single: bool,
    multiple: bool,
}

impl<'a> OrderingInputs<'a> {
    fn new(policy: Policy, args: &'a [Argument]) -> Self {
        let mut fixed = args.iter().filter(|arg| arg.positional());
        let source = fixed.next();
        let many = fixed.next().is_some();
        let spread = Origin::Open(Spread::Positional);
        let open = args.iter().any(|arg| arg.origin == spread);
        let fallback = args
            .iter()
            .find(|arg| arg.label.as_deref() == Some("default"));
        let direct = args
            .iter()
            .filter(|arg| arg.positional() || arg.origin == spread)
            .fold(Type::Never, |ty, arg| ty.join(arg.value.ty.clone()));
        Self {
            source,
            fallback,
            direct,
            single: !many && (source.is_some() || open),
            multiple: policy == Policy::Extremum && (many || (open && fallback.is_none())),
        }
    }

    fn input(&self) -> &Type {
        self.source.map_or(&self.direct, |arg| &arg.value.ty)
    }

    fn sources(&self) -> &[Type] {
        match self.input() {
            Type::Union(types) => types.as_slice(),
            ty => std::slice::from_ref(ty),
        }
    }

    // A noniterable alternative only rules out that particular source.
    // Check each source's full element type before joining the alternatives.
    fn possible_item(
        &self,
        checker: &Checker<'_>,
        accepts: impl Fn(&Type) -> bool,
    ) -> Option<Type> {
        self.sources()
            .iter()
            .filter_map(|ty| checker.iteration_type(ty))
            .filter(accepts)
            .reduce(Type::join)
    }
}

impl Checker<'_> {
    pub(super) fn ordering_hint(&self, policy: Policy, args: &[Argument]) -> Option<Type> {
        let inputs = OrderingInputs::new(policy, args);
        // Check the body once, and only supply a type when all possible
        // arities agree on what the key receives.
        if !inputs.single {
            return inputs.multiple.then_some(inputs.direct);
        }
        if !inputs.multiple {
            return self.iteration_type(inputs.input());
        }
        let single = inputs.possible_item(self, |_| true);
        single
            .is_none_or(|item| item == inputs.direct)
            .then_some(inputs.direct)
    }

    pub(super) fn extremum_signature(&mut self, args: &[Argument], span: &Span) -> Binding {
        let inputs = OrderingInputs::new(Policy::Extremum, args);
        let fallback = inputs.fallback;
        if let Some(arg) = fallback
            && inputs.multiple
        {
            self.error(&arg.span, "min and max default requires a single iterable");
        }
        let key = args.iter().find(|arg| arg.label.as_deref() == Some("key"));
        let keywords = args
            .iter()
            .filter(|arg| arg.origin == Origin::Open(Spread::Keyword));
        let dynamic_key = keywords.clone().next().is_some();
        let iterable = |item| {
            let nonempty = inputs
                .source
                .and_then(|arg| arg.literal.nonempty)
                .or_else(|| matches!(inputs.input(), Type::Tuple(_)).then_some(true));
            let fallback = match fallback {
                Some(arg) => arg.value.ty.clone(),
                None => keywords.fold(Type::Never, |ty, arg| ty.join(arg.value.ty.clone())),
            };
            Extremum::iterable(item, nonempty, fallback)
        };

        let chosen = if !inputs.single {
            Extremum::direct(inputs.direct)
        } else if !inputs.multiple {
            let site = inputs.source.map_or(span, |arg| &arg.span);
            iterable(self.iter_element(inputs.input(), site))
        } else {
            // An open spread can change arity. Discard impossible input
            // shapes before checking the key against the remaining ones.
            let accepts = |ty: &Type| match key {
                None => dynamic_key || ordered(ty),
                Some(arg) if arg.value.policy == Policy::Len => self.has_length(ty),
                Some(arg) => {
                    let expected = ordering::key_type(ty.clone());
                    self.project_callback(&expected, &arg.value)
                        .is_some_and(|b| {
                            self.assignable(&expected, &b.ty) && ordering::ordered_result(&b.ty)
                        })
                }
            };
            if let Some(item) = inputs.possible_item(self, accepts) {
                let one = iterable(item);
                // An optional spread may be absent. A fixed argument must
                // itself be a valid candidate for the multiple-value form.
                let valid_fixed = inputs.source.is_none() || inputs.sources().iter().any(accepts);
                let direct = match inputs.direct {
                    ty if accepts(&ty) => ty,
                    Type::Union(types) if valid_fixed => types
                        .into_iter()
                        .filter(accepts)
                        .fold(Type::Never, Type::join),
                    _ => Type::Never,
                };
                Extremum {
                    item: one.item.join(direct.clone()),
                    result: one.result.join(direct),
                }
            } else {
                Extremum::direct(inputs.direct)
            }
        };
        if key.is_none() && !dynamic_key && !ordered(&chosen.item) {
            self.error(
                span,
                "min and max need numeric, str or bool elements of one kind or an explicit key",
            );
        }
        if let Some(arg) = key
            && arg.value.policy == Policy::Len
            && !self.has_length(&chosen.item)
        {
            self.error(&arg.span, "len key requires items with a length");
        }
        chosen.binding()
    }
}

impl Binding {
    /// A function type supplies positional slots only, so a projected
    /// extremum cannot rely on either a key or a default.
    pub(super) fn project_extremum(
        checker: &Checker<'_>,
        inputs: &[(String, Type)],
    ) -> Option<Self> {
        let result = match inputs {
            [] => return None,
            [(_, source)] => checker.iteration_type(source)?,
            _ => inputs
                .iter()
                .fold(Type::Never, |ty, (_, value)| ty.join(value.clone())),
        };
        ordered(&result).then(|| Self::function(inputs.to_vec(), result, &[], Policy::Positional))
    }
}

fn promote(a: Type, b: Type) -> Type {
    match (a, b) {
        (Type::Any, _) | (_, Type::Any) => Type::Any,
        (Type::Float, _) | (_, Type::Float) => Type::Float,
        _ => Type::Int,
    }
}

impl Binding {
    pub(super) fn project_reduction(
        &mut self,
        checker: &Checker<'_>,
        inputs: &[(String, Type)],
    ) -> Option<()> {
        let Type::Function { params, result } = &mut self.ty else {
            return None;
        };
        let source = &inputs.first()?.1;
        let item = checker.iteration_type(source)?;
        let start = inputs.get(1).map(|(_, ty)| ty);
        **result = checker
            .reduction_type(
                self.policy,
                &item,
                Literal::default().with_tuple(source),
                start.unwrap_or(&Type::Int),
            )
            .ok()?;
        params.first_mut()?.1 = source.clone();
        if let Some(start) = start {
            params.get_mut(1)?.1 = start.clone();
        }
        self.parameters.clear();
        self.policy = Policy::Positional;
        Some(())
    }
}
