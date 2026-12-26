//! Resolve explicit method receivers and receiver-style function calls.
//! Source navigation keeps the original binding while signatures and
//! inference use the parameters visible at this particular call.
use super::*;

impl Query<'_> {
    /// An interface's parameter names are independent of the implementing
    /// class. Infer them from the actual implementation selected by the
    /// qualified receiver, including implementations on primitive types.
    pub(super) fn method_bindings(
        &mut self,
        owner: Option<&Ty>,
        method: &Id,
        actual: &Ty,
    ) -> Bindings {
        let bindings = self.bindings(actual);
        let Some(owner) = owner
            .filter(|ty| ty.is_class())
            .and_then(|ty| ty.symbol.as_ref())
        else {
            return bindings;
        };
        let server = self.server;
        if server.symbol(owner).kind != Kind::Interface || actual.symbol.as_ref() == Some(owner) {
            return bindings;
        }
        let mut result = Bindings::from([("Self".to_owned(), Value::deref_once(actual.clone()))]);
        let names = self.generic_names(owner);
        if owner.0 == "u://stdlib/core/interfaces.u"
            && server.symbol(owner).name == "Iterable"
            && let Some(item) = self.element(actual, None)
            && let Some(name) = names.first()
        {
            result.insert(name.clone(), item);
            return result;
        }
        let contract = server.symbol(method);
        if !names.is_empty()
            && let Some(symbol) = actual.symbol.as_ref()
            && server.ancestors(symbol).contains(owner)
            && let Some(found) = server.member(symbol, &contract.name)
            && &found != method
        {
            let implementation = server.symbol(&found);
            let inputs = contract
                .params
                .iter()
                .zip(&implementation.params)
                .map(|(expected, ty)| (annotation(expected), annotation(ty)));
            let output = contract.ty.as_deref().zip(implementation.ty.as_deref());
            for (template, ty) in inputs.chain(output) {
                if let Some(actual) = self.annotated(&found, ty, &bindings) {
                    self.bind_template(template, &actual, names, &mut result, false);
                }
            }
        }
        result
    }

    pub(super) fn signature_bindings(
        &mut self,
        uri: &str,
        callee: usize,
        owner: &Ty,
        method: &Id,
    ) -> Bindings {
        if owner.is_class()
            && self.server.qualified_method(owner.symbol.as_ref(), method)
            && let Some(Argument::Single((None, span))) = self.server.documents[uri]
                .index()
                .flow
                .call_arguments(callee)
                .and_then(|args| args.first())
            && let Some(actual) = self.expr(uri, span)
            && (actual.symbol == owner.symbol
                || owner
                    .symbol
                    .as_ref()
                    .is_some_and(|id| self.server.symbol(id).kind == Kind::Interface))
        {
            return self.method_bindings(Some(owner), method, &actual);
        }
        self.bindings(owner)
    }

    pub(super) fn chain_function(&mut self, uri: &str, token: usize, recv: &Ty) -> Option<Id> {
        let doc = self.server.documents.get(uri)?;
        let index = doc.index();
        if recv.is_class()
            || !index.flow.calls.contains_key(&token)
            || index.double_colon(token.checked_sub(1)?)
            || recv
                .symbol
                .as_ref()
                .is_some_and(|id| !self.server.can_chain(id))
        {
            return None;
        }
        // A union may have no single member declaration to navigate to,
        // even when every branch has a method. Only treat the occurrence
        // as a free-function reference if all owners allow that fallback.
        if let Some(span) = index.receivers.get(&token)
            && let Some(ty) = doc.types.get(&(span.start, span.end))
            && let Type::Union(items) = match ty {
                Type::Ref(inner) => inner.as_ref(),
                _ => ty,
            }
        {
            let name = index.token(token);
            if items.len() > 64
                || !items.iter().all(|item| {
                    matches!(item, Type::Tuple(_) | Type::Unit)
                        || self
                            .checked_type(uri, span.start, item, 0)
                            .is_some_and(|value| {
                                value.symbol.as_ref().is_some_and(|owner| {
                                    self.server.can_chain(owner)
                                        && self.server.member(owner, name).is_none()
                                })
                            })
                })
            {
                return None;
            }
        }
        let token = index.tokens.get(token)?;
        let id = self.server.by_name(uri, &token.text, token.span.start)?;
        let target = self.server.target(id.clone());
        let declaration = self.server.symbol(&target);
        if declaration.kind == Kind::Function {
            return (!declaration.params.is_empty()).then_some(id);
        }
        if matches!(
            declaration.kind,
            Kind::Variable | Kind::Constant | Kind::Parameter
        ) {
            let value = self.value(target, token.span.start, None)?;
            if value.references == 0
                && !value.is_class()
                && (value.callable.is_some()
                    || value.callback_inputs().is_some_and(|p| !p.is_empty()))
            {
                return Some(id);
            }
        }
        None
    }

    pub(super) fn supply_receiver(
        called: &Ty,
        native: Option<Intrinsic>,
        args: &mut Arguments,
        n: usize,
    ) -> usize {
        let Some(recv) = &called.chained else {
            return n;
        };
        let callback = match native {
            Some(Intrinsic::Map) => Some("function"),
            Some(Intrinsic::Filter) => Some("predicate"),
            _ => None,
        };
        let mut n = n;
        if let Some(label) = callback
            && let Some(i) = args
                .iter()
                .position(|(name, _)| name.as_deref() == Some(label))
        {
            let (_, value) = args.remove(i);
            args.insert(0, (None, value));
            if n == i {
                n = 0;
            } else if n < i {
                n += 1;
            }
        }
        let at = usize::from(callback.is_some()).min(args.len());
        args.insert(at, (None, Some(recv.clone())));
        n + usize::from(n >= at)
    }
}

impl Server {
    pub(crate) fn qualified_method(&self, owner: Option<&Id>, method: &Id) -> bool {
        owner.is_some_and(|id| {
            matches!(self.symbol(id).kind, Kind::Class | Kind::Interface)
                && !id.0.starts_with("python://")
                && !self.documents[&id.0].index().is_interface
        }) && self.symbol(method).kind == Kind::Method
    }

    // Python subclass adapters can point to ordinary U functions. Their
    // receiver was already bound when the Python method was selected.
    fn can_chain(&self, id: &Id) -> bool {
        self.symbol(id).kind != Kind::Module
            && !id.0.starts_with("python://")
            && !self.documents[&id.0].index().is_interface
            && self.python_class(id).is_none()
    }

    /// Follow plain aliases without inferring an arbitrary initializer for
    /// every visible variable during completion. Unstable aliases are left
    /// to point queries, which know the exact call position.
    pub(crate) fn chain_declaration(&self, mut id: Id) -> Option<Id> {
        for _ in 0..12 {
            id = self.target(id);
            let symbol = self.symbol(&id);
            if symbol.kind == Kind::Function || self.callback_declaration(&id).is_some() {
                return Some(id);
            }
            if !matches!(symbol.kind, Kind::Variable | Kind::Constant) {
                return None;
            }
            let index = self.documents[&id.0].index();
            if index.flow.writes.contains_key(&id.1) || symbol.ty.is_some() {
                return None;
            }
            let span = symbol.initializer.as_ref()?;
            if index.flow.lambdas.contains_key(span) {
                return Some(id);
            }
            let token = index.tokens.get(index.first(span.start))?;
            if token.span != *span || token.kind != TokenKind::Ident {
                return None;
            }
            id = self.by_name(&id.0, &token.text, token.span.start)?;
        }
        None
    }

    fn callback_declaration(&self, id: &Id) -> Option<(&str, &str)> {
        let symbol = self.symbol(id);
        if !matches!(
            symbol.kind,
            Kind::Variable | Kind::Constant | Kind::Parameter
        ) {
            return None;
        }
        let text = symbol.ty.as_deref()?;
        if text.len() > 4096 {
            return None;
        }
        function_parts(text)
    }

    pub(crate) fn chain_callback(
        &self,
        receiver: &Receiver,
        id: &Id,
    ) -> Option<(String, Vec<Parameter>)> {
        let (inputs, output) = self.callback_declaration(id)?;
        if receiver.class || !self.can_chain(&receiver.symbol) || receiver.projected.is_some() {
            return None;
        }
        let fields = split_top(inputs, ',');
        let explicit = fields.get(1..)?;
        let label = format!(
            "{}: fn({}) -> {output}",
            self.symbol(id).name,
            explicit.join(", ")
        );
        let params = explicit
            .iter()
            .map(|ty| Parameter {
                name: String::new(),
                label: ty.to_string(),
                kind: ParameterKind::PositionalOnly,
            })
            .collect();
        Some((label, params))
    }

    /// A chained int call supplies the value already. Only strings can
    /// accept an explicit base here. Other host calls use their own members.
    pub(crate) fn chained_int_base(&self, receiver: Option<&Receiver>) -> Option<bool> {
        let receiver = receiver?;
        if receiver.class || receiver.projected.is_some() || !self.can_chain(&receiver.symbol) {
            return None;
        }
        Some(!receiver.reference && self.builtin_type("str").as_ref() == Some(&receiver.symbol))
    }

    /// Expose only functions whose leading input can accept the receiver.
    /// Named U imports and lexical aliases keep their own completion labels.
    pub(crate) fn chain_candidate(&self, receiver: &Receiver, id: &Id) -> bool {
        if receiver.class || !self.can_chain(&receiver.symbol) {
            return false;
        }
        let s = self.symbol(id);
        let Some(value) = receiver.bindings.get("Self") else {
            return false;
        };
        let first = if let Some((inputs, _)) = self.callback_declaration(id) {
            let Some(first) = split_top(inputs, ',').first().copied() else {
                return false;
            };
            first
        } else if let Some(first) = s.params.first()
            && matches!(
                first.kind,
                ParameterKind::PositionalOnly
                    | ParameterKind::PositionalOrNamed
                    | ParameterKind::VarPositional
            )
        {
            annotation(first)
        } else {
            return false;
        };
        let mut query = Query::new(self);
        let (head, args) = parts(first);
        if id.0 == "u://stdlib/core/prelude.u" {
            return match s.name.as_str() {
                "map" | "filter" | "collect" | "iter" | "batched" | "enumerate" | "zip"
                | "sorted" | "sum" | "min" | "max" | "anyOf" | "allOf" => {
                    query.element(value, None).is_some()
                }
                "reversed" => matches!(value.name.as_str(), "str" | "Array" | "tuple"),
                "next" => value.name == "Iterator",
                "bool" | "str" => true,
                "int" | "float" => {
                    !receiver.reference
                        && matches!(value.name.as_str(), "int" | "float" | "bool" | "str")
                        && self.builtin_type(&value.name).as_ref() == Some(&receiver.symbol)
                }
                "abs" => !receiver.reference && matches!(value.name.as_str(), "int" | "float"),
                "len" => matches!(value.name.as_str(), "str" | "Array" | "Dict" | "tuple"),
                _ => false,
            };
        }
        let generics = query.generic_names(id);
        let accepts = |name: &str, value: &Ty| {
            matches!(name, "" | "any" | "Any" | "object")
                || primitive_name(name) == value.name
                || generics.iter().any(|g| g == name)
        };
        if !accepts(head, value) {
            return false;
        }
        args.iter()
            .zip(&value.args)
            .all(|(arg, value)| accepts(parts(arg).0, value))
    }

    pub(crate) fn chain_form(
        &self,
        receiver: &Receiver,
        id: &Id,
        params: &[Parameter],
    ) -> Option<(usize, Receiver)> {
        if receiver.class
            || !(self.symbol(id).kind == Kind::Function
                || matches!(self.symbol(id).kind, Kind::Variable | Kind::Constant)
                    && self.documents[&id.0]
                        .index()
                        .flow
                        .returns
                        .contains_key(&id.1))
            || !self.can_chain(&receiver.symbol)
            || receiver.projected.is_some()
        {
            return None;
        }
        let position = usize::from(matches!(
            Intrinsic::of(self, id),
            Some(Intrinsic::Map | Intrinsic::Filter)
        ));
        let ty = receiver.bindings.get("Self")?;
        let parameter = params.get(position)?;
        let mut query = Query::new(self);
        let mut bindings = Bindings::new();
        query.bind_template(
            annotation(parameter),
            ty,
            query.generic_names(id),
            &mut bindings,
            false,
        );
        if id.0 == "u://stdlib/core/prelude.u"
            && let Some(item) = query.element(ty, None)
            && annotation(parameter).starts_with("Iterable<")
            && let Some(name) = parts(annotation(parameter)).1.first()
            // The open variadic overload uses Iterable<any>. That literal
            // also appears in the callback and result, and is not a generic.
            && *name != "any"
        {
            bindings.insert((*name).into(), item);
        }
        Some((
            position,
            Receiver {
                symbol: receiver.symbol.clone(),
                class: false,
                reference: receiver.reference,
                projected: None,
                bindings,
            },
        ))
    }

    pub(crate) fn owner_parameter(&self, receiver: &Receiver) -> String {
        let query = Query::new(self);
        let names = query.generic_names(&receiver.symbol);
        let owner = &self.symbol(&receiver.symbol).name;
        if names.is_empty() {
            format!("self: {owner}")
        } else {
            format!("self: {owner}<{}>", names.join(", "))
        }
    }
}
