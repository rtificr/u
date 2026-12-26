//! Runtime argument binding and invocation. A call does not retain a borrow
//! of an environment, receiver or interpreter state across user code.
use super::*;

/// Only native dictionary entry lookups distinguish a receiver from a
/// value. User function returns and foreign calls are value boundaries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ResultUse {
    Value,
    Receiver,
    /// A native method that never copies the existing elements. This
    /// lets growing buckets avoid a complete depth walk at each append.
    ShallowReceiver,
}

type Receiver = (Rc<RefCell<Instance>>, Rc<Class>);
type Arguments<'a> = Option<&'a [u_syntax::CallArg]>;

/// A fixed positional call already arrives in parameter order. Other shapes
/// keep the original argument indices produced by the full binder.
enum Inputs {
    Ordered(std::vec::IntoIter<Value>),
    Matched(std::vec::IntoIter<Option<(Value, usize)>>),
}

impl Inputs {
    fn supplied(&mut self, index: usize) -> Option<(Value, usize)> {
        match self {
            Self::Ordered(values) => values.next().map(|value| (value, index)),
            Self::Matched(slots) => slots.next().flatten(),
        }
    }
}

fn simple_signature(function: &Function) -> bool {
    function.parameters.is_empty()
        && function
            .specs
            .iter()
            .all(|spec| spec.kind == u_syntax::ParameterKind::PositionalOrNamed)
        && function
            .params
            .iter()
            .map(|(_, ty)| ty)
            .chain(function.result.as_ref())
            .all(|ty| {
                matches!(
                    ty,
                    Type::Any | Type::Bool | Type::Int | Type::Float | Type::Str | Type::Unit
                )
            })
}

fn arg_span<'a>(args: Arguments<'a>, index: usize, fallback: &'a Span) -> &'a Span {
    args.and_then(|a| a.get(index))
        .map(|arg| &arg.value.span)
        .unwrap_or(fallback)
}

impl Session {
    pub(super) fn bound(
        &self,
        instance: Rc<RefCell<Instance>>,
        method: &str,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let class = instance.borrow().class.clone();
        let (function, owner) = class
            .lookup(method)
            .ok_or_else(|| s.error(span, format!("unknown member `{method}` on {}", class.name)))?;
        Ok(Value::BoundMethod(instance, function, owner))
    }

    #[inline]
    pub(super) fn call(
        &self,
        callable: Value,
        mut args: CallArgs,
        s: &Source,
        span: &Span,
        syntax: Arguments<'_>,
    ) -> Outcome<Value> {
        // Internal callbacks (operators, sort keys and iterator adapters)
        // bypass expression_call. Snapshot their data exactly once here.
        let passing = Passing::for_call(&callable);
        for arg in args.positional.iter_mut().chain(args.named.values_mut()) {
            let value = std::mem::replace(arg, Value::Unit);
            *arg = passing.capture(self, value, s, span)?;
        }
        self.call_for(callable, args, s, span, syntax, ResultUse::Value)
    }

    /// All supplied arguments are captured already. Forward through
    /// signature guards and callable instances without copying them again.
    pub(super) fn call_for(
        &self,
        callable: Value,
        mut args: CallArgs,
        s: &Source,
        span: &Span,
        syntax: Arguments<'_>,
        result_use: ResultUse,
    ) -> Outcome<Value> {
        let _depth = s.at(span, self.reserve_depth(3))?;
        match callable {
            Value::Function(function) => {
                self.invoke_function(function, None, args, s, span, syntax)
            }
            Value::BoundMethod(instance, function, owner) => {
                self.invoke_function(function, Some((instance, owner)), args, s, span, syntax)
            }
            Value::UnboundMethod(owner, name) => {
                if args.positional.is_empty() {
                    return Err(s.error(
                        span,
                        format!("{}::{name} requires a positional receiver", owner.name()),
                    ));
                }
                let at = arg_span(syntax, 0, span);
                let target = self.receiver_value(args.positional.remove(0), s, at)?;
                if matches!(owner, MethodOwner::Native("any")) && name == "eq" {
                    return self.dynamic_eq(target, args, s, span);
                }
                let bound = self.bind_qualified(owner, &name, target, s, at)?;
                self.call_for(
                    bound,
                    args,
                    s,
                    span,
                    syntax.and_then(|a| a.get(1..)),
                    result_use,
                )
            }
            Value::BoundEnumMethod(target, function) => {
                // An associated function retains its owner for recursive
                // constructor lookup but has no implicit value parameter.
                if matches!(*target, Value::Tag(..)) {
                    args.positional.insert(0, *target);
                }
                self.invoke_function(function, None, args, s, span, None)
            }
            Value::CheckedFunction(function) => {
                let layers = function
                    .prior
                    .iter()
                    .chain(std::iter::once(&function.contract));
                for layer in layers.clone().rev() {
                    args = CallArgs::positional(self.bind(
                        &layer.params,
                        &layer.names,
                        args,
                        s,
                        span,
                        syntax,
                    )?);
                }
                let mut value =
                    self.call_for(function.inner.clone(), args, s, span, syntax, result_use)?;
                for layer in layers {
                    value = if layer.result == Type::Unit {
                        Value::Unit
                    } else {
                        s.at(span, self.coerce_in(&layer.result, &layer.names, value))?
                    };
                }
                Ok(value)
            }
            Value::Instance(instance) if instance.borrow().class.is_callable() => {
                let callable = self.bound(instance, "call", s, span)?;
                self.call_for(callable, args, s, span, syntax, result_use)
            }
            Value::Class(class) => self.construct(class, args, s, span, syntax),
            Value::Builtin(Builtin::Sorted) => self.sorted(args, s, span),
            Value::Builtin(Builtin::Reversed) => self.reversed(args, s, span),
            Value::Builtin(Builtin::Next) => self.next_item(args, s, span),
            Value::Builtin(
                kind @ (Builtin::Iter
                | Builtin::Map
                | Builtin::Filter
                | Builtin::Enumerate
                | Builtin::Batched
                | Builtin::Zip),
            ) => self.iterator_call(kind, args, s, span),
            Value::Builtin(
                kind @ (Builtin::Collect
                | Builtin::Sum
                | Builtin::Min
                | Builtin::Max
                | Builtin::Any
                | Builtin::All),
            ) => self.aggregate(kind, args, s, span),
            Value::Builtin(function) => function.invoke(args, self, s, span),
            Value::Native(function) => s.at(span, function(s.at(span, args.require_positional())?)),
            Value::Method(receiver, name) => self.method(
                *receiver,
                &name,
                args,
                collection::MethodSite {
                    source: s,
                    span,
                    first_span: arg_span(syntax, 0, span),
                    result_use,
                },
            ),
            Value::Foreign(object) => s.at(span, object.call_with_context(args, &self.context)),
            Value::IteratorNext(iter) => {
                if !args.is_empty() {
                    return Err(s.error(span, "next expects no arguments"));
                }
                let item = self.pull(&Value::Iterator(iter), s, span)?;
                Ok(self.option(item))
            }
            Value::TagConstructor(name, kind, disc, owner) => {
                let fields = match kind {
                    VariantConstructor::Fields(fields) => {
                        if !args.positional.is_empty() {
                            return Err(s.error(span, "field variants require every named field"));
                        }
                        self.bind(
                            &fields,
                            &Names::signature(&fields, None, &owner.env),
                            args,
                            s,
                            span,
                            syntax,
                        )?
                    }
                    VariantConstructor::Tuple(types) => {
                        let params = types
                            .into_iter()
                            .map(|t| (String::new(), t))
                            .collect::<Vec<_>>();
                        self.bind(
                            &params,
                            &Names::signature(&params, None, &owner.env),
                            args,
                            s,
                            span,
                            syntax,
                        )?
                    }
                    VariantConstructor::Unit => {
                        return Err(s.error(span, "unit variants are values"));
                    }
                };
                Ok(Value::Tag(name, fields, disc, Some(owner)))
            }
            other => Err(s.error(span, format!("{} is not callable", other.kind()))),
        }
    }

    /// Check the shape of the call before running any default expression.
    /// Slots retain the caller's argument index for diagnostics.
    fn slots(
        params: &[(String, Type)],
        args: CallArgs,
        s: &Source,
        span: &Span,
        syntax: Arguments<'_>,
    ) -> Outcome<Vec<Option<(Value, usize)>>> {
        let count = args.positional.len();
        if count > params.len() {
            return Err(s.error(
                span,
                format!("expected {} arguments, found {count}", params.len()),
            ));
        }
        let mut values = vec![None; params.len()];
        for (i, value) in args.positional.into_iter().enumerate() {
            values[i] = Some((value, i));
        }
        for (offset, (name, value)) in args.named.into_iter().enumerate() {
            let i = offset + count;
            let Some(target) = params
                .iter()
                .position(|(label, _)| !label.is_empty() && label == &name)
            else {
                return Err(s.error(
                    arg_span(syntax, i, span),
                    format!("unknown named argument `{name}`"),
                ));
            };
            if values[target].replace((value, i)).is_some() {
                return Err(s.error(
                    arg_span(syntax, i, span),
                    format!("duplicate argument `{name}`"),
                ));
            }
        }
        Ok(values)
    }

    /// Match all emitted arguments before defaults run. At the call site a
    /// variadic type applies to one element. In the body the captured values
    /// are fresh typed U containers, including when the caller supplied none.
    fn function_slots(
        params: &mut [(String, Type)],
        specs: &[u_syntax::ParameterSpec],
        args: CallArgs,
        s: &Source,
        span: &Span,
        syntax: Arguments<'_>,
    ) -> Outcome<Vec<Option<(Value, usize)>>> {
        use u_syntax::ParameterKind::{PositionalOrNamed, VarKeyword, VarPositional};
        if specs.iter().all(|spec| spec.kind == PositionalOrNamed) {
            return Self::slots(params, args, s, span, syntax);
        }
        let mut matcher = u_types::ArgumentMatcher::for_function(params, specs);
        let mut values = vec![None; params.len()];
        let mut rest = Vec::new();
        let mut options = IndexMap::new();
        let count = args.positional.len();
        for (i, value) in args.positional.into_iter().enumerate() {
            let slot = s.at(arg_span(syntax, i, span), matcher.next_slot(None))?;
            if specs[slot].kind == VarPositional {
                rest.push(value);
            } else {
                values[slot] = Some((value, i));
            }
        }
        for (offset, (label, value)) in args.named.into_iter().enumerate() {
            let i = count + offset;
            let slot = s.at(arg_span(syntax, i, span), matcher.next_slot(Some(&label)))?;
            if specs[slot].kind == VarKeyword {
                options.insert(Key::S(label), value);
            } else {
                values[slot] = Some((value, i));
            }
        }
        s.at(span, matcher.finish())?;
        for (i, (_, ty)) in params.iter_mut().enumerate() {
            let collected = match specs[i].kind {
                VarPositional => {
                    *ty = Type::Array(Box::new(std::mem::replace(ty, Type::Any)));
                    Value::Array(Rc::new(RefCell::new(std::mem::take(&mut rest))))
                }
                VarKeyword => {
                    *ty = Type::Dict(
                        Box::new(Type::Str),
                        Box::new(std::mem::replace(ty, Type::Any)),
                    );
                    Value::Dict(Rc::new(RefCell::new(std::mem::take(&mut options))))
                }
                _ => continue,
            };
            // A packed parameter may span several operands, so errors on
            // the whole container belong to the call, not a single operand.
            values[i] = Some((collected, usize::MAX));
        }
        Ok(values)
    }

    fn bind(
        &self,
        params: &[(String, Type)],
        names: &Names,
        args: CallArgs,
        s: &Source,
        span: &Span,
        syntax: Arguments<'_>,
    ) -> Outcome<Vec<Value>> {
        let values = Self::slots(params, args, s, span, syntax)?;
        params
            .iter()
            .zip(values)
            .enumerate()
            .map(|(index, ((label, ty), value))| {
                let Some((value, i)) = value else {
                    let name = if label.is_empty() {
                        (index + 1).to_string()
                    } else {
                        label.clone()
                    };
                    return Err(s.error(span, format!("missing argument `{name}`")));
                };
                s.at(
                    arg_span(syntax, i, span),
                    self.coerce_argument(ty, names, value, s, label),
                )
            })
            .collect()
    }
    fn invoke_function(
        &self,
        function: Rc<Function>,
        receiver: Option<Receiver>,
        args: CallArgs,
        s: &Source,
        span: &Span,
        syntax: Arguments<'_>,
    ) -> Outcome<Value> {
        let site = |error: Signal| error.via(s, span, format!("called `{}` here", function.name));
        if matches!(function.body, generator::Body::Ordinary(_))
            && let Some(value) = self.try_scalar_leaf(
                &function,
                receiver.as_ref().map(|(instance, _)| instance.as_ref()),
                &args,
            )
        {
            return value.map_err(|error| site(error.boundary(&function.source)));
        }
        let frame = Frame::local(&function.env, &function.source);
        for parameter in &function.parameters {
            let hint = receiver
                .as_ref()
                .and_then(|(instance, _)| instance.borrow().parameters.get(parameter).cloned())
                .unwrap_or_else(|| Names::default().hint(&Type::Generic(parameter.clone())));
            frame
                .env
                .0
                .borrow_mut()
                .parameters
                .insert(parameter.clone(), hint);
        }
        // Simple signatures contain no lexical type names to instantiate.
        // Keep a fresh frame and the same per-input and return checks.
        let mut instantiated;
        let resolved;
        let (names, params, result, mut values) = if simple_signature(&function) {
            let params = function.params.as_slice();
            let inputs = if args.named.is_empty() && args.positional.len() == params.len() {
                Inputs::Ordered(args.positional.into_iter())
            } else {
                Inputs::Matched(Self::slots(params, args, s, span, syntax)?.into_iter())
            };
            (Names::default(), params, function.result.as_ref(), inputs)
        } else {
            let names = Names::signature(&function.params, function.result.as_ref(), &frame.env);
            instantiated = function
                .params
                .iter()
                .map(|(name, ty)| (name.clone(), frame.env.instantiate(ty)))
                .collect::<Vec<_>>();
            resolved = function.result.as_ref().map(|ty| frame.env.instantiate(ty));
            let slots =
                Self::function_slots(&mut instantiated, &function.specs, args, s, span, syntax)?;
            (
                names,
                instantiated.as_slice(),
                resolved.as_ref(),
                Inputs::Matched(slots.into_iter()),
            )
        };
        if let Some((instance, owner)) = receiver {
            s.at(
                span,
                frame
                    .env
                    .define("self", Value::Instance(instance.clone()), true, None),
            )?;
            if let Some(parent) = &owner.parent {
                s.at(
                    span,
                    frame
                        .env
                        .define("super", Value::Super(instance, parent.clone()), true, None),
                )?;
            }
        }
        for (index, (name, ty)) in params.iter().enumerate() {
            let value = if let Some((value, i)) = values.supplied(index) {
                s.at(
                    arg_span(syntax, i, span),
                    self.coerce_argument(ty, &names, value, s, name),
                )?
            } else if let Some(default) = &function.defaults[index] {
                let value = self
                    .eval_argument(default, &frame)
                    .map_err(|error| site(error.boundary(&function.source)))?;
                function
                    .source
                    .at(
                        &default.span,
                        self.coerce_argument(ty, &names, value, &function.source, name),
                    )
                    .map_err(site)?
            } else {
                return Err(s.error(span, format!("missing argument `{name}`")));
            };
            s.at(
                span,
                frame.env.define(name, value, false, Some(names.hint(ty))),
            )?;
        }
        drop(values);
        let generator::Body::Ordinary(body) = &function.body else {
            let Some(Type::Iterator(element)) = result else {
                return Err(s.error(
                    span,
                    "generator functions must declare an Iterator<T> result",
                ));
            };
            let element = names.hint(element);
            return Ok(self.generator(function, frame, element, s, span));
        };
        let (value, result_span) = match self.eval(body, &frame) {
            Ok(value) => (value, body.span.clone()),
            Err(Signal::Return(value, span)) => (value, span),
            Err(error) => return Err(site(error.boundary(&function.source))),
        };
        if matches!(result, Some(Type::Unit)) {
            return Ok(Value::Unit);
        }
        function
            .source
            .at(
                &result_span,
                self.narrow(result.map(|ty| names.hint(ty)).as_ref(), value),
            )
            .map_err(site)
    }

    fn construct(
        &self,
        class: Rc<Class>,
        args: CallArgs,
        s: &Source,
        span: &Span,
        syntax: Arguments<'_>,
    ) -> Outcome<Value> {
        let instance = Rc::new(RefCell::new(Instance {
            class: class.clone(),
            fields: HashMap::new(),
            parameters: HashMap::new(),
            on_specialize: None,
        }));
        self.heap.track(&instance);
        let init = class.lookup("init");
        if init.is_none() && !args.is_empty() {
            return Err(s.error(span, format!("{} takes no arguments", class.name)));
        }
        let mut lineage = vec![];
        let mut here = Some(&class);
        while let Some(owner) = here {
            lineage.push(owner);
            here = owner.parent.as_ref();
        }
        for owner in lineage.into_iter().rev() {
            let frame = Frame::local(&owner.env, &owner.source);
            s.at(
                span,
                frame
                    .env
                    .define("self", Value::Instance(instance.clone()), true, None),
            )?;
            if let Some(parent) = &owner.parent {
                s.at(
                    span,
                    frame.env.define(
                        "super",
                        Value::Super(instance.clone(), parent.clone()),
                        true,
                        None,
                    ),
                )?;
            }
            for field in &owner.fields {
                let site = |error: Signal| {
                    error.via(
                        s,
                        span,
                        format!("initializing `{}.{}`", owner.name, field.name),
                    )
                };
                let value = self
                    .eval(&field.value, &frame)
                    .map_err(|signal| match signal {
                        Signal::Return(_, span) => {
                            site(owner.source.error(&span, "return in field initializer"))
                        }
                        other => site(other.boundary(&owner.source)),
                    })?;
                let annotation = field
                    .annotation
                    .as_ref()
                    .map(|ty| Hint::resolve(ty.clone(), &owner.env))
                    .or_else(|| self.initializer_type(&owner.source, &field.value, &value));
                let value = owner
                    .source
                    .at(&field.value.span, self.narrow(annotation.as_ref(), value))
                    .map_err(site)?;
                let binding = Binding {
                    value,
                    constant: field.constant,
                    dynamic_import: false,
                    annotation,
                };
                instance
                    .borrow_mut()
                    .fields
                    .insert(field.name.clone(), Rc::new(RefCell::new(binding)));
            }
        }
        if let Some((function, owner)) = init {
            self.invoke_function(
                function,
                Some((instance.clone(), owner)),
                args,
                s,
                span,
                syntax,
            )?;
        }
        Ok(Value::Instance(instance))
    }
}
