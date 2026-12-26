//! Call checking keeps evaluation in source order and argument matching in
//! declaration order. The same rules apply to functions and decorators.
use super::*;
use arguments::{Argument, Origin};
use u_syntax::{CallArg, Decorator, Expr};

/// Instantiated parameter contract at a checked call site. Slot binding
/// is shared by the checker and runtime.
#[derive(Clone, Debug)]
pub struct CallContract {
    params: Vec<(String, Type)>,
    specs: Vec<ParameterSpec>,
    policy: Policy,
}

impl CallContract {
    pub fn matcher(&self) -> ArgumentMatcher<'_> {
        ArgumentMatcher::new(&self.params, &self.specs, self.policy)
    }
}

/// Matches positional arguments followed by distinct keyword arguments.
/// The caller preserves keyword order and rejects duplicate keys, including
/// duplicates contributed by separate mappings.
pub struct ArgumentMatcher<'a> {
    params: &'a [(String, Type)],
    specs: &'a [ParameterSpec],
    policy: Policy,
    positional_only: bool,
    varargs: Option<usize>,
    kwargs: Option<usize>,
    consumed: usize,
    filled: Vec<bool>,
}

impl Policy {
    pub(super) fn positional_only(self) -> bool {
        if let Policy::Scalar(kind) = self {
            return kind != ScalarBuiltin::Int;
        }
        matches!(
            self,
            Policy::Positional
                | Policy::ArrayIndex
                | Policy::DictGet
                | Policy::DictFallback
                | Policy::DictUpdate
                | Policy::IterableMethod
                | Policy::NativeC
                | Policy::Assert
                | Policy::Len
                | Policy::Iteration
                | Policy::Iter
                | Policy::Next
                | Policy::Filter
                | Policy::Reversed
                | Policy::Predicate
        )
    }
}

impl<'a> ArgumentMatcher<'a> {
    /// Create a fresh binder for an ordinary U function or method. An empty
    /// specs slice denotes required positional-or-named parameters.
    pub fn for_function(params: &'a [(String, Type)], specs: &'a [ParameterSpec]) -> Self {
        Self::new(params, specs, Policy::Ordinary)
    }

    fn new(params: &'a [(String, Type)], specs: &'a [ParameterSpec], policy: Policy) -> Self {
        let specs = &specs[..specs.len().min(params.len())];
        let positional_only = policy.positional_only()
            || (!params.is_empty() && params.iter().all(|(name, _)| name.is_empty()));
        Self {
            params,
            specs,
            policy,
            positional_only,
            varargs: specs
                .iter()
                .position(|s| s.kind == ParameterKind::VarPositional),
            kwargs: specs
                .iter()
                .position(|s| s.kind == ParameterKind::VarKeyword),
            consumed: 0,
            filled: vec![false; params.len()],
        }
    }

    fn spec(&self, index: usize) -> ParameterSpec {
        self.specs.get(index).copied().unwrap_or_default()
    }

    // None means positional overflow. Analysis counts all extra arguments
    // before reporting it, while execution stops at the first such value.
    fn position(&mut self, label: Option<&str>) -> Result<Option<usize>, String> {
        use ParameterKind::{KeywordOnly, PositionalOnly, VarKeyword, VarPositional};
        let index = if let Some(label) = label {
            let label = if self.policy == Policy::StrSplit && label == "maxsplit" {
                "maxSplit"
            } else {
                label
            };
            if self.positional_only {
                return Err("this call accepts positional arguments only".into());
            }
            // A positional-only spelling is legal in **kwargs. It never
            // binds that positional-only slot.
            let named = self.params.iter().position(|(name, _)| name == label);
            let fixed = named.filter(|&i| {
                !matches!(
                    self.spec(i).kind,
                    PositionalOnly | VarPositional | VarKeyword
                )
            });
            fixed.or(self.kwargs).ok_or_else(|| {
                if self.policy == Policy::Print {
                    format!(
                        "unknown named argument `{label}`. For printed values, this call accepts positional arguments only. Named options are `sep`, `end` and `flush`"
                    )
                } else if named.is_some_and(|i| self.spec(i).kind == PositionalOnly) {
                    format!("argument `{label}` is positional-only")
                } else {
                    format!("unknown named argument `{label}`")
                }
            })?
        } else {
            if self.policy == Policy::Fields {
                return Err("field variants require every field by name".into());
            }
            let index = self
                .varargs
                .map_or(self.consumed, |stop| self.consumed.min(stop));
            self.consumed += 1;
            if index >= self.params.len() || self.spec(index).kind == VarKeyword {
                return Ok(None);
            }
            if self.spec(index).kind == KeywordOnly {
                return Err(format!(
                    "keyword-only argument `{}` must be supplied by name",
                    self.params[index].0
                ));
            }
            index
        };
        if self.filled[index] && !matches!(self.spec(index).kind, VarPositional | VarKeyword) {
            return Err(format!(
                "argument `{}` supplied more than once",
                self.params[index].0
            ));
        }
        self.filled[index] = true;
        Ok(Some(index))
    }

    fn overflow(&self) -> String {
        let expected = self
            .specs
            .iter()
            .position(|s| {
                matches!(
                    s.kind,
                    ParameterKind::KeywordOnly | ParameterKind::VarKeyword
                )
            })
            .unwrap_or(self.params.len());
        format!(
            "expected at most {expected} positional arguments, found {}",
            self.consumed
        )
    }

    fn missing(&self) -> impl Iterator<Item = String> + '_ {
        self.params
            .iter()
            .enumerate()
            .filter_map(|(index, (name, _))| {
                let spec = self.spec(index);
                if self.filled[index]
                    || spec.optional
                    || matches!(
                        spec.kind,
                        ParameterKind::VarPositional | ParameterKind::VarKeyword
                    )
                {
                    return None;
                }
                let kind = if spec.kind == ParameterKind::KeywordOnly {
                    "keyword-only "
                } else {
                    ""
                };
                if name.is_empty() {
                    Some(format!(
                        "missing required positional argument {}",
                        index + 1
                    ))
                } else {
                    Some(format!("missing required {kind}argument `{name}`"))
                }
            })
    }

    /// C signatures forbid ordinary integer-to-float widening.
    pub fn requires_exact_numeric(&self) -> bool {
        self.policy == Policy::NativeC
    }

    /// Consume one emitted argument and return its declaration index.
    /// A variadic slot may be returned more than once.
    pub fn next_slot(&mut self, label: Option<&str>) -> Result<usize, String> {
        self.position(label)?.ok_or_else(|| self.overflow())
    }

    /// Consume one emitted value and return its instantiated type.
    pub fn next_type(&mut self, label: Option<&str>) -> Result<&'a Type, String> {
        let i = self.next_slot(label)?;
        Ok(&self.params[i].1)
    }

    /// Check required slots only once all expansions have completed.
    pub fn finish(self) -> Result<(), String> {
        // A dynamic keyword mapping may be empty or supply a base. Only
        // the emitted keys determine whether int needs its positional value.
        if self.policy == Policy::Scalar(ScalarBuiltin::Int)
            && self.filled.as_slice() == [false, true]
        {
            return Err("missing required argument `value`".into());
        }
        self.missing().next().map_or(Ok(()), Err)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Record {
    None,
    Direct,
    Spread,
}

impl Checker<'_> {
    pub(super) fn call(&mut self, callee: &Expr, args: &[CallArg], span: &Span) -> Type {
        let (callable, receiver) = self.call_target(callee);
        // Always visit the arguments, even on an invalid or dynamic receiver.
        let Some(evaluated) = self.arguments(&callable, args, receiver) else {
            return Type::Any;
        };
        let record = if args.iter().any(|arg| arg.spread.is_some()) {
            Record::Spread
        } else {
            Record::Direct
        };
        self.invoke(callable, &evaluated, span, record)
    }

    pub(super) fn decorate(&mut self, mut binding: Binding, decorators: &[Decorator]) -> Binding {
        for decorator in decorators.iter().rev() {
            if decorator.name == "lang" {
                continue;
            }
            let span = &decorator.span;
            let mut path = decorator.name.split('.');
            let mut callable = self.lookup(path.next().unwrap_or_default(), span);
            for member in path {
                callable = self.member(&callable.ty, member, span);
            }
            if decorator.factory {
                let arguments = decorator
                    .arguments
                    .iter()
                    .map(|value| Argument {
                        label: None,
                        value: self.expression(value),
                        span: value.span.clone(),
                        origin: Origin::Direct,
                        literal: arguments::Literal::of(value, None),
                    })
                    .collect::<Vec<_>>();
                callable = Binding::new(self.invoke(callable, &arguments, span, Record::None));
            }
            let argument = Argument {
                label: None,
                value: binding,
                span: span.clone(),
                origin: Origin::Direct,
                literal: arguments::Literal::default(),
            };
            binding = Binding::new(self.invoke(callable, &[argument], span, Record::None));
        }
        binding
    }

    pub(super) fn has_length(&self, ty: &Type) -> bool {
        match ty {
            Type::Array(_)
            | Type::Dict(..)
            | Type::Tuple(_)
            | Type::Str
            | Type::Any
            | Type::Never => true,
            Type::Union(items) => items.iter().all(|t| self.has_length(t)),
            _ => self.foreign_instance(ty),
        }
    }
    fn argument_type(&self, expected: &Type, value: &Binding) -> Option<Type> {
        if matches!(expected, Type::Function { .. }) {
            self.project_callback(expected, value)
                .map(|binding| binding.ty)
        } else {
            Some(value.stored_type())
        }
    }

    /// Each argument belongs to one declaration slot. Fixed parameters bind
    /// at most once. Each variadic slot binds every matching argument in
    /// source order. Defaults and empty variadics provide no type evidence.
    fn argument_slots<'a>(
        &mut self,
        params: &[(String, Type)],
        policy: Policy,
        specs: &[ParameterSpec],
        args: &'a [Argument],
        span: &Span,
    ) -> Vec<(usize, &'a Argument)> {
        let mut matcher = ArgumentMatcher::new(params, specs, policy);
        let mut matched = Vec::with_capacity(args.len());
        let mut valid = true;
        let mut open = false;
        let mut overflow = false;
        for arg in args {
            // Explicit values can conflict or overflow even when the
            // total number of emitted arguments isn't known statically.
            if matches!(arg.origin, Origin::Open(_)) {
                open = true;
                continue;
            }
            match matcher.position(arg.label.as_deref()) {
                Ok(Some(position)) => {
                    if arg.origin != Origin::Shifted {
                        matched.push((position, arg));
                    }
                }
                Ok(None) => overflow = true,
                Err(message) => {
                    self.error(&arg.span, message);
                    valid = false;
                }
            }
        }
        if open {
            arguments::project_open(
                params,
                specs,
                policy,
                matcher.positional_only,
                args,
                &mut matcher.filled,
                &mut matched,
            );
        }
        if valid {
            if specs.is_empty() && !open && args.len() != params.len() {
                self.error(
                    span,
                    format!("expected {} arguments, found {}", params.len(), args.len()),
                );
            } else if overflow {
                self.error(span, matcher.overflow());
            } else {
                for message in matcher.missing() {
                    self.error(span, message);
                }
            }
        }
        // Named arguments can be reordered without changing the information
        // used to infer a generic from the first declared parameter.
        matched.sort_by_key(|(position, _)| *position);
        matched
    }

    fn invoke(&mut self, callee: Binding, args: &[Argument], span: &Span, record: Record) -> Type {
        if callee.ty == Type::Never || args.iter().any(|a| a.value.ty == Type::Never) {
            return Type::Never;
        }
        if let Some(choices) = &callee.call_choices {
            return choices.iter().fold(Type::Never, |ty, choice| {
                ty.join(self.invoke(choice.clone(), args, span, Record::None))
            });
        }
        if callee.unbound {
            let Some((receiver, rest)) = args.split_first().filter(|(a, _)| a.label.is_none())
            else {
                self.error(span, "qualified methods require a positional receiver");
                return Type::Any;
            };
            let actual = &receiver.value.ty;
            if matches!(receiver.origin, Origin::Open(_)) {
                // The runtime checks the first slot of an open spread.
                return Type::Any;
            }
            let Some(bound) = self.bind_receiver(&callee, actual) else {
                if let Type::Function { params, .. } = &callee.ty {
                    self.error(
                        &receiver.span,
                        format!("expected receiver of type {}, found {actual}", params[0].1),
                    );
                }
                return Type::Any;
            };
            let result = self.invoke(bound, rest, span, record);
            if record == Record::Spread
                && let Some(contract) = self.call_contracts.get_mut(span)
            {
                contract.params.insert(0, ("self".into(), actual.public()));
                contract.specs.insert(
                    0,
                    ParameterSpec {
                        kind: ParameterKind::PositionalOnly,
                        optional: false,
                    },
                );
            }
            return result;
        }
        if callee.ty == Type::Any || self.foreign_instance(&callee.ty) {
            return Type::Any;
        }
        if let Type::Union(choices) = callee.ty {
            return choices.into_iter().fold(Type::Never, |ty, choice| {
                let branch = Binding {
                    ty: choice,
                    policy: callee.policy,
                    parameters: callee.parameters.clone(),
                    param_specs: callee.param_specs.clone(),
                    ..Binding::new(Type::Any)
                };
                ty.join(self.invoke(branch, args, span, Record::None))
            });
        }
        let signature = if matches!(callee.ty, Type::Function { .. }) {
            callee
        } else if let Some(signature) = self.callable(&callee.ty) {
            if let Type::Object(id) = &callee.ty
                && self.shapes[id].foreign
                && !self.shapes[id].methods.contains_key("init")
            {
                // A host class without a declared initializer has a
                // dynamic constructor and statically known instances.
                return Type::named(id, vec![Type::Any; self.shapes[id].generics.len()]);
            }
            signature
        } else {
            self.error(span, format!("value of type {} is not callable", callee.ty));
            return Type::Any;
        };
        let signature = if signature.policy == Policy::Extremum {
            self.extremum_signature(args, span)
        } else {
            signature
        };
        let Type::Function { mut params, result } = signature.ty else {
            self.error(span, "invalid callable signature");
            return Type::Any;
        };
        if signature.policy == Policy::Len
            && let [arg] = args
            && !self.has_length(&arg.value.ty)
        {
            self.error(
                &arg.span,
                format!(
                    "len requires a collection, string or foreign value, found {}",
                    arg.value.ty
                ),
            );
        }
        let mut specs = signature.param_specs;
        if let Policy::Scalar(kind) = signature.policy {
            specs = kind.call_specs(&mut params, args);
        }
        if signature.policy == Policy::DictGet {
            params.push(("fallback".into(), Type::Any));
            specs = vec![
                ParameterSpec::default(),
                ParameterSpec {
                    optional: true,
                    ..ParameterSpec::default()
                },
            ];
        }
        if signature.policy == Policy::Assert {
            params.truncate(1);
            if args.len() > 1 || args.iter().any(|a| matches!(a.origin, Origin::Open(_))) {
                params.push(("message".into(), Type::Str));
                specs = vec![ParameterSpec::default(); 2];
                specs[1].optional = true;
            }
        }
        if signature.policy == Policy::Range {
            // A single positional argument names the end unless the call
            // explicitly names a bound. Step never changes this convention.
            let short = args.iter().filter(|a| a.positional()).count() == 1
                && !args.iter().any(|a| {
                    matches!(a.origin, Origin::Open(_))
                        || matches!(a.label.as_deref(), Some("start" | "end"))
                });
            params = ["start", "end", "step"]
                .into_iter()
                .skip(usize::from(short))
                .map(|name| (name.to_owned(), Type::Int))
                .collect();
            specs = params
                .iter()
                .map(|(name, _)| ParameterSpec {
                    optional: name != "end",
                    ..ParameterSpec::default()
                })
                .collect();
        }
        let mut positions = self.argument_slots(&params, signature.policy, &specs, args, span);
        let result = if let Policy::Scalar(kind) = signature.policy {
            Box::new(kind.call_result(self, args, *result))
        } else if signature.policy.stream() {
            Box::new(self.stream_result(signature.policy, args, span))
        } else if signature.policy == Policy::Zip {
            // The keyword and expansion contracts still use ordinary matching.
            positions.retain(|(position, _)| *position != 0);
            Box::new(self.zip_result(args))
        } else if signature.policy == Policy::DictGet {
            // Only two fixed arguments guarantee a fallback. An open
            // expansion may leave the one-argument compatibility form.
            match (
                signature.dict_value.as_deref(),
                args.iter().filter(|arg| arg.positional()).nth(1),
            ) {
                (Some(value), Some(fallback))
                    if fallback.literal.nonempty == Some(false)
                        && matches!(
                            (value, &fallback.value.ty),
                            (Type::Array(_), Type::Array(_)) | (Type::Dict(..), Type::Dict(..))
                        ) =>
                {
                    // A fresh [] or {} has no aliases or elements that can
                    // contradict the stored collection type. Keep variables,
                    // nonempty literals and different shapes as real joins.
                    if record == Record::Direct {
                        params[1].1 = value.clone();
                    }
                    Box::new(value.clone())
                }
                (Some(value), Some(fallback)) => {
                    Box::new(value.clone().join(fallback.value.stored_type()))
                }
                _ => result,
            }
        } else {
            result
        };
        if signature.policy.reduces() {
            return self.reduction(signature.policy, &positions, span);
        }
        let mut substitutions = HashMap::new();
        if signature.policy.iterates() {
            let keyed = signature.policy == Policy::Sorted
                && args.iter().any(|arg| {
                    arg.label.as_deref() == Some("key")
                        || matches!(arg.origin, Origin::Open(u_syntax::Spread::Keyword))
                });
            // The type variables correspond to leading iterable operands.
            // A builtin collection is accepted via the for-loop protocol,
            // even if it doesn't implement the nominal Iterable interface.
            positions.retain(|(position, arg)| {
                let Some(name) = signature.parameters.get(*position) else {
                    return true;
                };
                let item = self.iter_element(&arg.value.ty, &arg.span);
                if let Err(message) = signature.policy.check_items(&arg.value.ty, &item, keyed) {
                    self.error(&arg.span, message);
                }
                substitutions.insert(name.clone(), item);
                false
            });
        }
        if matches!(
            signature.policy,
            Policy::Sorted | Policy::Reversed | Policy::Batched
        ) {
            // The source alone determines T. A key must never refine a
            // dynamic source. Runtime expansions use the iteration protocol.
            params[0].1 = Type::Any;
        } else if !signature.parameters.is_empty() {
            // Infer non-callback inputs first. A polymorphic callback then
            // receives the argument types already determined by its caller,
            // regardless of whether the callback comes first or last.
            for callbacks in [false, true] {
                for &(position, arg) in &positions {
                    let expected = &params[position].1;
                    if expected.has_callable() != callbacks {
                        continue;
                    }
                    let hint = expected.substitute(&substitutions);
                    let Some(actual) = self.argument_type(&hint, &arg.value) else {
                        continue;
                    };
                    self.infer(expected, &actual, &signature.parameters, &mut substitutions);
                }
            }
        }
        for parameter in &signature.parameters {
            substitutions.entry(parameter.clone()).or_insert(Type::Any);
        }
        for (position, arg) in positions {
            let expected = params[position].1.substitute(&substitutions);
            if record != Record::None && arg.origin == Origin::Direct && !self.bootstrap {
                self.argument_types
                    .push((arg.span.clone(), expected.public()));
            }
            let Some(actual) = self.argument_type(&expected, &arg.value) else {
                self.error(
                    &arg.span,
                    "function cannot satisfy this positional callback signature",
                );
                continue;
            };
            if matches!(&expected, Type::Function { .. }) && arg.value.policy == Policy::Fields {
                self.error(
                    &arg.span,
                    "a named-field constructor cannot satisfy a positional function type",
                );
            } else if matches!(
                signature.policy,
                Policy::Sorted | Policy::ArraySort | Policy::Extremum
            ) && params[position].0 == "key"
            {
                if !ordering::ordered_result(&actual) {
                    self.error(&arg.span, "ordering key must return a number, str or bool");
                } else if arg.value.policy == Policy::Len
                    && let Type::Function { params, .. } = &expected
                    && let [(_, item)] = params.as_slice()
                    && !self.has_length(item)
                {
                    self.error(&arg.span, "len key requires items with a length");
                } else {
                    self.require(&expected, &actual, &arg.span);
                }
            } else if signature.policy == Policy::Assert && expected == Type::Bool {
                self.require_condition(&actual, &arg.span);
            } else if matches!(signature.policy, Policy::DictGet | Policy::DictFallback)
                && position == 0
            {
                self.dictionary_key(&expected, &actual, &arg.span);
            } else if matches!(
                signature.policy,
                Policy::IterableMethod | Policy::DictUpdate
            ) {
                let wanted = self.iter_element(&expected, &arg.span);
                let mut element = self.iter_element(&actual, &arg.span);
                if signature.policy == Policy::DictUpdate {
                    element = match self.update_pair(element) {
                        Ok(pair) => pair,
                        Err(message) => {
                            self.error(&arg.span, message);
                            continue;
                        }
                    };
                }
                self.require(&wanted, &element, &arg.span);
            } else if signature.policy == Policy::Range
                || (signature.policy == Policy::Scalar(ScalarBuiltin::Int) && position == 1)
                || (signature.policy == Policy::StrSplit && position == 1)
                || (matches!(signature.policy, Policy::Enumerate | Policy::Batched)
                    && position == 1)
                || (signature.policy == Policy::ArrayIndex && position == 0)
            {
                self.require_index(&actual, &arg.span);
            } else if signature.policy == Policy::NativeC
                && actual != Type::Any
                && expected != actual
            {
                self.error(
                    &arg.span,
                    format!("C argument requires exact type {expected}, found {actual}"),
                );
            } else {
                self.require(&expected, &actual, &arg.span);
            }
        }
        if !self.bootstrap
            && record != Record::None
            && (record == Record::Spread || signature.policy == Policy::NativeC)
        {
            let params = params
                .into_iter()
                .map(|(name, ty)| (name, ty.substitute(&substitutions).public()))
                .collect();
            self.call_contracts.insert(
                span.clone(),
                CallContract {
                    params,
                    specs,
                    policy: signature.policy,
                },
            );
        }
        result.substitute(&substitutions)
    }
}
