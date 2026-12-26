mod dict_row;

use super::*;
use u_syntax::{CallArg, ComparisonOp, MatchArm};

enum SimpleMethod<'a> {
    Append(&'a Expr),
    Length(&'a str),
    Lookup(&'a str, &'a Expr, Option<&'a Expr>),
}

impl<'a> SimpleMethod<'a> {
    fn parse(name: &'a str, args: &'a [CallArg]) -> Option<Self> {
        let positional = |arg: &CallArg| arg.name.is_none() && arg.spread.is_none();
        match (u_syntax::contracts::canonical_name("Dict", name), args) {
            ("get", [key]) if positional(key) => Some(Self::Lookup(name, &key.value, None)),
            (name @ ("get" | "getOr" | "getOrInsert"), [key, default])
                if positional(key) && positional(default) =>
            {
                Some(Self::Lookup(name, &key.value, Some(&default.value)))
            }
            ("append" | "push", [arg]) if positional(arg) => Some(Self::Append(&arg.value)),
            ("len" | "isEmpty", []) => Some(Self::Length(name)),
            _ => None,
        }
    }

    fn linked(&self, receiver: &Value, name: &str) -> bool {
        (!matches!(self, Self::Lookup(..)) || matches!(receiver, Value::Dict(_)))
            && contract::method(receiver, name).is_some()
    }
}

impl Session {
    pub(super) fn values(&self, items: &[Expr], frame: &Frame) -> Outcome<Vec<Value>> {
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            values.push(self.eval(item, frame)?);
        }
        Ok(values)
    }

    /// Bind the argument's value before evaluating its siblings. Even a
    /// newly returned collection can contain shared rows, for example the
    /// result of shallowCopy(). Explicit references keep their identity.
    pub(super) fn eval_argument(&self, expr: &Expr, frame: &Frame) -> Outcome<Value> {
        Passing::Value.capture(self, self.raw(expr, frame)?, &frame.source, &expr.span)
    }

    pub(super) fn eval(&self, expr: &Expr, frame: &Frame) -> Outcome<Value> {
        let mut value = self.raw(expr, frame)?;
        frame.source.at(&expr.span, value.check_depth())?;
        // These expressions read existing storage. Freshly computed values
        // already own their storage and can be moved to the caller.
        if matches!(
            expr.kind,
            ExprKind::Name(_)
                | ExprKind::Index { .. }
                | ExprKind::Member { .. }
                | ExprKind::Unary {
                    op: UnaryOp::Deref,
                    ..
                }
        ) {
            value.detach();
        }
        Ok(value)
    }
    // A direct lookup followed by a member or subscript can address
    // stored data. Do not pass this mode through arbitrary expressions.
    pub(super) fn raw_receiver(
        &self,
        expr: &Expr,
        frame: &Frame,
        result_use: call::ResultUse,
    ) -> Outcome<Value> {
        if let ExprKind::Call { callee, args } = &expr.kind {
            let _depth = self.enter(&frame.source, &expr.span)?;
            self.expression_call(callee, args, frame, &expr.span, result_use)
        } else {
            self.raw(expr, frame)
        }
    }

    pub(super) fn raw(&self, expr: &Expr, frame: &Frame) -> Outcome<Value> {
        let source = &frame.source;
        let span = &expr.span;
        let _depth = self.enter(source, span)?;
        match &expr.kind {
            ExprKind::GeneratorBody(_) => {
                Err(source.error(span, "generator body requires a function declaration"))
            }
            ExprKind::Ellipsis => Ok(Value::Ellipsis),
            ExprKind::Int(n) => Ok(Value::Int(*n)),
            ExprKind::Float(f) => Ok(Value::Float(*f)),
            ExprKind::Bool(b) => Ok(Value::Bool(*b)),
            ExprKind::Str(s) => Ok(Value::Str(s.clone())),
            ExprKind::Interpolated(parts) => {
                let mut text = String::new();
                for part in parts {
                    match part {
                        u_syntax::StringPart::Text(literal) => text.push_str(literal),
                        u_syntax::StringPart::Field {
                            expr,
                            format,
                            format_span,
                        } => {
                            let value = self.eval(expr, frame)?;
                            let result = match &value {
                                Value::Foreign(host) => host.format(format),
                                _ => formatting::render(&value, format),
                            };
                            text.push_str(
                                &source.at(format_span.as_ref().unwrap_or(&expr.span), result)?,
                            );
                        }
                    }
                }
                Ok(Value::Str(text))
            }
            ExprKind::Name(name) => frame
                .env
                .get(name)
                .ok_or_else(|| source.error(span, format!("unknown variable {name}"))),

            ExprKind::Array(_)
            | ExprKind::Dict(_)
            | ExprKind::Tuple(_)
            | ExprKind::Lambda { .. }
            | ExprKind::Slice { .. } => self.literal(expr, frame),
            ExprKind::Unary { .. } => self.eval_unary(expr, frame),
            ExprKind::Membership {
                needle,
                container,
                negated,
            } => {
                let item = self.eval(needle, frame)?;
                // A key lookup must not copy or traverse dictionary values.
                // Iterables take their own snapshots inside iterate().
                let values = self.raw(container, frame)?;
                let found = self.contains(item, values, container, &frame.source, span)?;
                Ok(Value::Bool(found != *negated))
            }
            ExprKind::ComparisonChain { first, rest } => {
                self.compare_chain(first, rest, frame, false)
            }
            ExprKind::Binary { left, op, right } => self.eval_binary(left, *op, right, frame, span),
            ExprKind::Assign { .. } | ExprKind::CompoundAssign { .. } | ExprKind::Update { .. } => {
                self.assignment(expr, frame)
            }
            ExprKind::Index { target, index } => self.read_index(target, index, frame),
            ExprKind::Member {
                target,
                name,
                qualified: true,
            } => self.qualified(target, name, frame, span),
            ExprKind::Member {
                target,
                name,
                qualified: false,
            } => self.eval_member(target, name, frame, span),
            ExprKind::Call { callee, args } => {
                self.expression_call(callee, args, frame, span, call::ResultUse::Value)
            }
            // An expression-only block introduces no names. Keep the
            // evaluation depth but avoid an empty link in every lookup.
            ExprKind::Block(items)
                if items
                    .iter()
                    .all(|s| matches!(s, Stmt::Expr(_) | Stmt::Return { .. })) =>
            {
                self.items(items, frame)
            }
            ExprKind::Block(items) => self.items(items, &frame.child()),

            ExprKind::If { .. } | ExprKind::While { .. } => self.branch(expr, frame),
            ExprKind::Raise(value) => self.raise(value.as_deref(), frame, span),
            ExprKind::Try {
                body,
                handlers,
                finally,
            } => self.try_expression(body, handlers, finally.as_deref(), frame),
            ExprKind::Break => Err(Signal::Break(span.clone())),
            ExprKind::Continue => Err(Signal::Continue(span.clone())),
            ExprKind::Comprehension {
                kind,
                element,
                clauses,
            } => self.comprehension(kind, element, clauses, frame),
            ExprKind::With {
                manager,
                binding,
                body,
            } => self.managed(manager, binding.as_ref(), body, frame),
            ExprKind::For {
                binding,
                iterable,
                body,
            } => self.for_loop(binding, iterable, body, frame),
            ExprKind::Match { value, arms } => self.match_value(value, arms, frame, span),
        }
    }

    fn literal(&self, expr: &Expr, frame: &Frame) -> Outcome<Value> {
        match &expr.kind {
            ExprKind::Array(items) => Ok(Value::Array(Rc::new(RefCell::new(
                self.values(items, frame)?,
            )))),
            ExprKind::Dict(entries) => self.dictionary(entries, frame),
            ExprKind::Tuple(items) if items.is_empty() => Ok(Value::Unit),
            ExprKind::Tuple(items) => Ok(Value::Tuple(self.values(items, frame)?)),
            ExprKind::Lambda { params, body } => self.lambda(params, body, frame),
            ExprKind::Slice { start, stop, step } => {
                let part = |e: &Option<Box<Expr>>| {
                    e.as_deref()
                        .map(|expr| self.eval(expr, frame).map(Box::new))
                        .transpose()
                };
                Ok(Value::Slice {
                    start: part(start)?,
                    stop: part(stop)?,
                    step: part(step)?,
                })
            }

            _ => unreachable!("literal"),
        }
    }
    fn eval_unary(&self, expr: &Expr, frame: &Frame) -> Outcome<Value> {
        let source = &frame.source;
        let span = &expr.span;
        match &expr.kind {
            ExprKind::Unary {
                op: UnaryOp::Ref,
                expr: target,
            } => {
                let place = self.place(target, frame)?;
                if let Place::Cell(cell) = place.base()
                    && cell.borrow().constant
                {
                    return Err(source.error(&target.span, "cannot borrow a constant binding"));
                }
                if let Place::Dict(dict, key, _) = &place
                    && !dict.borrow().contains_key(key)
                {
                    return Err(
                        source.error(&target.span, "cannot reference a missing dictionary key")
                    );
                }
                Ok(Value::Ref(place))
            }
            ExprKind::Unary {
                op: UnaryOp::Deref, ..
            } => source.at(span, self.place(expr, frame)?.raw(self)),
            ExprKind::Unary { op, expr: value } => {
                self.unary(*op, self.eval(value, frame)?, source, span)
            }

            _ => unreachable!("unary expression"),
        }
    }
    /// Membership is controlled by the container. A foreign needle alone
    /// cannot change dictionary-key or native iterator semantics.
    fn contains(
        &self,
        needle: Value,
        container: Value,
        expr: &Expr,
        s: &Source,
        span: &Span,
    ) -> Outcome<bool> {
        if matches!(container, Value::Dict(_)) {
            self.check_collection_receiver(s, expr, &container)?;
        }
        match container {
            Value::Foreign(object) => {
                s.at(span, object.contains_with_context(needle, &self.context))
            }
            Value::Dict(dict) => {
                let needle = s.at(span, self.dict_key(&dict, needle))?;
                Ok(dict.borrow().contains_key(&needle))
            }
            Value::Str(text) => match needle {
                Value::Str(part) => Ok(text.contains(part.as_str())),
                _ => Err(s.error(span, "a string membership test requires a string")),
            },
            other => {
                // Use the ordinary loop cursor for snapshot, iterator protocol
                // and alias semantics. Never pull beyond the first match.
                s.at(span, other.check_depth())?;
                let iter = self.iterate(other, s, span)?;
                while let Some(item) = self.pull(&iter, s, span)? {
                    if self.equal(&item, &needle, s, span)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    /// A false rich comparison can itself be the result. In a direct
    /// condition its truth has already been tested, so avoid invoking a
    /// host's __bool__ twice. Parentheses around a comparison end its chain.
    fn compare_chain(
        &self,
        first: &Expr,
        rest: &[(ComparisonOp, Expr)],
        frame: &Frame,
        condition: bool,
    ) -> Outcome<Value> {
        let s = &frame.source;
        let mut left = self.eval(first, frame)?;
        let mut start = first.span.start;
        let Some(((last, end), middle)) = rest.split_last() else {
            return Err(s.error(&first.span, "missing comparison operand"));
        };
        for (op, expr) in middle {
            let right = self.eval(expr, frame)?;
            let pair = start..expr.span.end;
            // An overloaded method receives a value parameter. Mutation of
            // its local array cannot change the next comparison's operand.
            let value = self.compare_pair(left, *op, copy(&right), expr, s, &pair)?;
            if !s.at(&pair, value.truthy())? {
                return Ok(if condition { Value::Bool(false) } else { value });
            }
            start = expr.span.start;
            left = right;
        }
        let right = match last {
            ComparisonOp::Binary(_) => self.eval(end, frame)?,
            ComparisonOp::In | ComparisonOp::NotIn => self.raw(end, frame)?,
        };
        self.compare_pair(left, *last, right, end, s, &(start..end.span.end))
    }

    fn compare_pair(
        &self,
        left: Value,
        op: ComparisonOp,
        right: Value,
        expr: &Expr,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        match op {
            ComparisonOp::Binary(op) => self.binary(left, op, right, s, span),
            ComparisonOp::In | ComparisonOp::NotIn => {
                let found = self.contains(left, right, expr, s, span)?;
                Ok(Value::Bool(found != matches!(op, ComparisonOp::NotIn)))
            }
        }
    }

    fn eval_binary(
        &self,
        left: &Expr,
        op: BinaryOp,
        right: &Expr,
        frame: &Frame,
        span: &Span,
    ) -> Outcome<Value> {
        let lhs = self.eval(left, frame)?;
        if ops::short_circuit(&lhs, op) {
            return Ok(lhs);
        }
        self.binary(lhs, op, self.eval(right, frame)?, &frame.source, span)
    }
    fn assignment(&self, expr: &Expr, frame: &Frame) -> Outcome<Value> {
        let source = &frame.source;
        let span = &expr.span;
        match &expr.kind {
            ExprKind::Assign { target, value } => self.assign(target, value, frame, span),
            ExprKind::CompoundAssign { target, op, value } => {
                // Pin the address and snapshot the left operand before the RHS.
                // The RHS may move a slot, change its contents or rebind a name.
                let place = self.place(target, frame)?;
                let left = source.at(&target.span, place.raw(self))?;
                source.at(&target.span, left.check_depth())?;
                let left = copy(&left);
                let right = self.eval(value, frame)?;
                let result = self.binary(left, *op, right, source, span)?;
                source.at(span, place.set(self, result))
            }
            ExprKind::Update { target, increment } => {
                self.update(self.place(target, frame)?, *increment, source, span)
            }

            _ => unreachable!("assignment"),
        }
    }
    fn eval_member(&self, target: &Expr, name: &str, frame: &Frame, span: &Span) -> Outcome<Value> {
        let receiver = self.member_receiver(target, name, frame)?;
        self.read_member(receiver, name, frame, span)
    }

    fn member_receiver(&self, target: &Expr, name: &str, frame: &Frame) -> Outcome<Value> {
        self.call_receiver(target, name, frame)
            .map(|(value, _)| value)
    }

    fn call_receiver(
        &self,
        target: &Expr,
        name: &str,
        frame: &Frame,
    ) -> Outcome<(Value, Option<Place>)> {
        let usage = match u_syntax::contracts::canonical_name("Dict", name) {
            "len" | "isEmpty" | "append" | "push" | "getOrInsert" | "setdefault" | "getOr"
            | "get" => call::ResultUse::ShallowReceiver,
            _ => call::ResultUse::Receiver,
        };
        let (receiver, reference) = match self.raw_receiver(target, frame, usage)? {
            Value::Ref(place) => (frame.source.at(&target.span, place.raw(self))?, Some(place)),
            value => (value, None),
        };
        self.check_collection_receiver(&frame.source, target, &receiver)?;
        Ok((receiver, reference))
    }

    fn read_member(
        &self,
        receiver: Value,
        name: &str,
        frame: &Frame,
        span: &Span,
    ) -> Outcome<Value> {
        let foreign = matches!(receiver, Value::Foreign(_));
        let value = self.member(receiver, name, &frame.source, span)?;
        if foreign {
            self.foreign_member(&frame.source, span, value)
        } else {
            Ok(value)
        }
    }
    fn branch(&self, expr: &Expr, frame: &Frame) -> Outcome<Value> {
        match &expr.kind {
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                if self.condition(condition, frame)? {
                    self.eval(then_branch, frame)
                } else if let Some(branch) = else_branch {
                    self.eval(branch, frame)
                } else {
                    Ok(Value::Unit)
                }
            }
            ExprKind::While { condition, body } => {
                while self.condition(condition, frame)? {
                    self.heap.safepoint();
                    if !self.loop_body(body, frame)? {
                        break;
                    }
                }
                Ok(Value::Unit)
            }

            _ => unreachable!("branch"),
        }
    }
    fn dictionary(&self, entries: &[(Expr, Expr)], frame: &Frame) -> Outcome<Value> {
        let mut dict = IndexMap::new();
        for (k, v) in entries {
            let key = frame.source.at(&k.span, key(&self.eval(k, frame)?))?;
            dict.insert(key, self.eval(v, frame)?);
        }
        Ok(Value::Dict(Rc::new(RefCell::new(dict))))
    }
    fn simple_method(
        &self,
        receiver: Value,
        operation: SimpleMethod<'_>,
        frame: &Frame,
        span: &Span,
        result_use: call::ResultUse,
    ) -> Outcome<Value> {
        let s = &frame.source;
        match operation {
            SimpleMethod::Append(arg) => {
                let item = self.eval_argument(arg, frame)?;
                let _depth = s.at(span, self.reserve_depth(3))?;
                if let Value::View(view) = &receiver {
                    s.at(span, view.check())?;
                    return Err(s.error(span, view::FIXED));
                }
                let Value::Array(array) = &receiver else {
                    return Err(s.error(span, "append requires an array"));
                };
                self.append_item(array, item, s, &arg.span)
            }
            SimpleMethod::Length(name) => {
                let _depth = s.at(span, self.reserve_depth(3))?;
                Self::method_length(&receiver, name, s, span)
            }
            SimpleMethod::Lookup(name, key, default) => {
                let Value::Dict(dict) = receiver else {
                    unreachable!("linked dictionary lookup")
                };
                // Arguments run eagerly, even on a hit. The ordinary dispatch
                // still owns key conversion, safepoints and storage contracts.
                let value = self.eval_argument(key, frame)?;
                let fallback = default
                    .map(|arg| self.eval_argument(arg, frame))
                    .transpose()?;
                let args = std::iter::once(value).chain(fallback);
                let _depth = s.at(span, self.reserve_depth(3))?;
                self.dict_method(
                    dict,
                    name,
                    args,
                    collection::MethodSite {
                        source: s,
                        span,
                        first_span: &key.span,
                        result_use,
                    },
                )
            }
        }
    }

    fn expression_call(
        &self,
        callee: &Expr,
        args: &[CallArg],
        frame: &Frame,
        span: &Span,
        result_use: call::ResultUse,
    ) -> Outcome<Value> {
        let s = &frame.source;
        u_syntax::validate_argument_labels(args)
            .map_err(|(span, message)| s.error(&span, message))?;
        // A directly invoked built-in need not allocate a first-class
        // bound method, a name string or an argument vector. Resolve the
        // receiver exactly once, before any arguments can rebind it.
        let mut implicit = None;
        let callable = if let ExprKind::Member {
            target,
            name,
            qualified: false,
        } = &callee.kind
        {
            let depth = self.enter(s, &callee.span)?;
            let (receiver, reference) = self.call_receiver(target, name, frame)?;
            if let Some(operation) = SimpleMethod::parse(name, args)
                && operation.linked(&receiver, name)
            {
                drop(depth);
                return self.simple_method(receiver, operation, frame, span, result_use);
            }
            // Only a missing member can use receiver-first function syntax.
            // Don't intercept exceptions from a Python descriptor or an
            // existing field, and keep an explicit reference for a free call.
            let mut value = if let Some(function) = self.chain_function(&receiver, name, frame) {
                let value = reference.map(Value::Ref).unwrap_or(receiver);
                implicit = Some((value, &target.span));
                function
            } else {
                self.read_member(receiver, name, frame, &callee.span)?
            };
            drop(depth);
            s.at(&callee.span, value.check_depth())?;
            value.detach();
            value
        } else {
            self.eval(callee, frame)?
        };
        let callable = if let Value::Method(receiver, name) = callable {
            if let Some(operation) = SimpleMethod::parse(&name, args)
                && operation.linked(&receiver, &name)
            {
                return self.simple_method(*receiver, operation, frame, span, result_use);
            }
            Value::Method(receiver, name)
        } else {
            callable
        };
        // Skip the general argument binder for a direct prelude length call.
        if implicit.is_none()
            && matches!(callable, Value::Builtin(Builtin::Len))
            && let [arg] = args
            && arg.name.is_none()
            && arg.spread.is_none()
        {
            let value =
                Passing::Size.capture(self, self.raw(&arg.value, frame)?, s, &arg.value.span)?;
            return self.call_for(
                callable,
                CallArgs::positional([value]),
                s,
                span,
                Some(args),
                result_use,
            );
        }
        let mut values = CallArgs::default();
        // Reserve the known positional prefix. A spread can change both
        // counts and is still evaluated at its original source position.
        let positional = args
            .iter()
            .take_while(|arg| arg.name.is_none() && arg.spread.is_none())
            .count();
        let chained = implicit.is_some();
        values
            .positional
            .reserve_exact(positional + usize::from(chained));
        let foreign = matches!(callable, Value::Foreign(_));
        let spread = args.iter().any(|arg| arg.spread.is_some());
        // Detach from the configuration before evaluation. A host conversion
        // may call back into U, including this same call site.
        let contract = if foreign || matches!(callable, Value::CheckedFunction(_)) {
            self.config.borrow().call_contracts.get(s, span).cloned()
        } else {
            None
        };
        // A checked function already narrows its arguments. Only retain
        // a stricter C boundary so a positional fn annotation cannot
        // silently widen an integer before reaching the C loader.
        let mut matcher = contract
            .as_deref()
            .map(u_types::CallContract::matcher)
            .filter(|matcher| foreign || matcher.requires_exact_numeric());
        let graph = ((chained || !args.is_empty()) && foreign && matcher.is_none())
            .then(|| self.config.borrow().inferred.clone());
        let signature = graph.as_ref().and_then(|types| types.get(s, &callee.span));
        let passing = Passing::for_call(&callable);
        if let Some((receiver, at)) = implicit {
            let receiver = passing.capture(self, receiver, s, at)?;
            let receiver = if foreign && matcher.is_none() {
                self.foreign_argument(signature, None, at, 0, receiver, s)?
            } else {
                receiver
            };
            values.positional.push(receiver);
            if let Some(matcher) = &mut matcher {
                self.check_emitted(&mut values, (0, 0), matcher, s, at)?;
            }
        }
        let mut shifted = false;
        for arg in args {
            let value = self.raw(&arg.value, frame)?;
            let previous = (values.positional.len(), values.named.len());
            if let Some(kind) = arg.spread {
                s.at(&arg.value.span, value.check_depth())?;
                self.expand_argument(&mut values, kind, value, passing, s, &arg.span)?;
                shifted = true;
            } else {
                let value = passing.capture(self, value, s, &arg.value.span)?;
                let value = if foreign && matcher.is_none() {
                    let known = if shifted && arg.name.is_none() {
                        None
                    } else {
                        signature
                    };
                    self.foreign_argument(
                        known,
                        Some(arg),
                        &arg.value.span,
                        values.positional.len(),
                        value,
                        s,
                    )?
                } else {
                    value
                };
                match &arg.name {
                    Some(name) => values.insert_keyword(name.clone(), value, s, &arg.span)?,
                    None => values.positional.push(value),
                }
            }
            if let Some(matcher) = &mut matcher {
                self.check_emitted(&mut values, previous, matcher, s, &arg.value.span)?;
            }
        }
        if let Some(matcher) = matcher {
            s.at(span, matcher.finish())?;
        }
        if chained && let Value::Builtin(kind @ (Builtin::Map | Builtin::Filter)) = callable {
            // The prelude takes callback, source, ... . Evaluate the receiver
            // before any callback expression, then restore declaration order.
            let label = if matches!(kind, Builtin::Map) {
                "function"
            } else {
                "predicate"
            };
            if let Some(callback) = values.named.shift_remove(label) {
                values.positional.insert(0, callback);
            } else if values.positional.len() > 1 {
                values.positional.swap(0, 1);
            } else {
                return Err(s.error(span, format!("missing {label} argument")));
            }
        }
        let result = self.call_for(
            callable,
            values,
            s,
            span,
            (!spread && !chained).then_some(args),
            result_use,
        )?;
        if foreign {
            self.foreign_result(s, span, result)
        } else {
            Ok(result)
        }
    }
    pub(super) fn update(
        &self,
        place: Place,
        increment: bool,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let old = s.at(span, place.raw(self))?;
        if !matches!(old, Value::Int(_) | Value::Float(_) | Value::Foreign(_)) {
            return Err(s.error(span, "updates require a number"));
        }
        let op = if increment {
            BinaryOp::Add
        } else {
            BinaryOp::Sub
        };
        let new = self.binary(old.clone(), op, Value::Int(1), s, span)?;
        s.at(span, place.set(self, new))?;
        Ok(old)
    }
    pub(super) fn member(
        &self,
        receiver: Value,
        name: &str,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        match receiver {
            Value::Instance(instance) => {
                let field = instance.borrow().fields.get(name).cloned();
                if let Some(field) = field {
                    return Ok(field.borrow().value.clone());
                }
                self.bound(instance, name, s, span)
            }
            Value::Super(instance, class) => {
                let (method, owner) = class
                    .lookup(name)
                    .ok_or_else(|| s.error(span, format!("unknown super method `{name}`")))?;
                Ok(Value::BoundMethod(instance, method, owner))
            }
            Value::Tag(_, _, disc, _) if name == "discriminator" => disc
                .map(|d| *d)
                .ok_or_else(|| s.error(span, "enum has no discriminator")),
            Value::Tag(_, _, _, Some(ref owner)) => {
                let name = self.enum_member_name(owner, name);
                let method = owner
                    .methods
                    .get(name)
                    .filter(|f| f.accepts_enum_receiver(owner))
                    .cloned()
                    .ok_or_else(|| {
                        s.error(span, format!("unknown enum instance method `{name}`"))
                    })?;
                Ok(Value::BoundEnumMethod(Box::new(copy(&receiver)), method))
            }
            Value::Enum(owner) => owner
                .constructor(name)
                .or_else(|| {
                    owner
                        .methods
                        .get(self.enum_member_name(&owner, name))
                        .cloned()
                        .map(|method| {
                            Value::BoundEnumMethod(Box::new(Value::Enum(owner.clone())), method)
                        })
                })
                .ok_or_else(|| s.error(span, format!("unknown enum member `{name}`"))),
            Value::Iterator(iter) if name == "next" => Ok(Value::IteratorNext(iter)),
            Value::Module(module) => {
                let cell = module
                    .borrow()
                    .get_export(name)
                    .ok_or_else(|| s.error(span, format!("module does not export `{name}`")))?;
                Ok(cell.borrow().value.clone())
            }
            Value::Foreign(object) => s.at(span, object.get_member(name)),
            other => {
                if let Some(kind) = contract::native_owner(&other)
                    && let Some(method) = contract::native_method(kind, name)
                {
                    return Ok(Value::Method(Box::new(other), method.name.into()));
                }
                if name == "iter" && matches!(other, Value::Tuple(_) | Value::Iterator(_)) {
                    return Ok(Value::Method(Box::new(other), name.into()));
                }
                Err(s.error(span, format!("unknown member `{name}` on {}", other.kind())))
            }
        }
    }

    pub(super) fn condition(&self, expr: &Expr, frame: &Frame) -> Outcome<bool> {
        let value = if let ExprKind::ComparisonChain { first, rest } = &expr.kind {
            let _depth = self.enter(&frame.source, &expr.span)?;
            let value = self.compare_chain(first, rest, frame, true)?;
            frame.source.at(&expr.span, value.check_depth())?;
            value
        } else {
            self.eval(expr, frame)?
        };
        if !matches!(value, Value::Bool(_) | Value::Foreign(_)) {
            return Err(frame.source.error(&expr.span, "condition must be bool"));
        }
        frame.source.at(&expr.span, value.truthy())
    }
    fn for_loop(
        &self,
        binding: &u_syntax::BindingPattern,
        iterable: &Expr,
        body: &Expr,
        frame: &Frame,
    ) -> Outcome<Value> {
        let source = &frame.source;
        let span = &iterable.span;
        let iter = self.iterate(self.receiver(iterable, frame)?, source, span)?;
        let mut row = control::Row::default();
        let assignment = bytecode::RowAssignment::compile(self, frame, binding, body);
        let ranges = assignment.as_ref().and_then(|plan| plan.range_rows(&iter));
        let dict = dict_row::Update::compile(self, frame, binding, body);
        while let Some(item) = self.pull(&iter, source, span)? {
            if assignment
                .as_ref()
                .is_some_and(|plan| plan.commit(self, &item).is_some())
            {
                if let Some(range) = &ranges {
                    range.prefix(self);
                }
                continue;
            }
            if dict
                .as_ref()
                .is_some_and(|plan| plan.commit(self, frame, &item, &iter).is_some())
            {
                continue;
            }
            let step = row.bind(self, frame, binding, item)?;
            if !self.loop_body(body, &step)? {
                break;
            }
            row.release(step);
        }
        Ok(Value::Unit)
    }

    fn pattern(
        &self,
        owner: &Rc<EnumType>,
        tag: &str,
        bindings: &[String],
        span: &Span,
        frame: &Frame,
    ) -> Outcome<String> {
        let s = &frame.source;
        let mut parts = tag.split('.');
        let first = parts.next().unwrap_or_default();
        let mut constructor = frame
            .env
            .get(first)
            .or_else(|| owner.constructor(first))
            .ok_or_else(|| s.error(span, format!("unknown pattern `{tag}`")))?;
        for part in parts {
            constructor = self.member(constructor, part, s, span)?;
        }
        let (tag, matched, arity) = match constructor {
            Value::Tag(tag, _, _, Some(owner)) => (tag, owner, 0),
            Value::TagConstructor(tag, kind, _, owner) => {
                let arity = match kind {
                    VariantConstructor::Unit => 0,
                    VariantConstructor::Tuple(t) => t.len(),
                    VariantConstructor::Fields(f) => f.len(),
                };
                (tag, owner, arity)
            }
            _ => return Err(s.error(span, "pattern must be an enum variant")),
        };
        if !Rc::ptr_eq(owner, &matched) {
            return Err(s.error(span, format!("pattern does not belong to {}", owner.name)));
        }
        if arity != bindings.len() {
            return Err(s.error(span, "pattern has wrong number of bindings"));
        }
        let mut names = HashSet::new();
        if bindings
            .iter()
            .any(|name| name != "_" && !names.insert(name))
        {
            return Err(s.error(span, "duplicate pattern binding"));
        }
        Ok(tag)
    }

    fn match_value(
        &self,
        expr: &Expr,
        arms: &[MatchArm],
        frame: &Frame,
        span: &Span,
    ) -> Outcome<Value> {
        let patterns = arms
            .iter()
            .map(|arm| (arm.tag.as_str(), arm.bindings.as_slice(), &arm.span));
        let (selected, scope) = self.select_arm(expr, patterns, frame, span)?;
        self.eval(&arms[selected].body, &scope)
    }

    /// Both eager evaluation and a suspended match must validate every
    /// pattern before entering the selected arm with its fresh bindings.
    pub(super) fn select_arm<'a>(
        &self,
        expr: &Expr,
        arms: impl ExactSizeIterator<Item = (&'a str, &'a [String], &'a Span)>,
        frame: &Frame,
        span: &Span,
    ) -> Outcome<(usize, Frame)> {
        let Value::Tag(tag, payload, _, Some(owner)) = self.eval(expr, frame)? else {
            return Err(frame
                .source
                .error(&expr.span, "match requires an enum value"));
        };
        let mut seen = HashSet::new();
        let mut selected = None;
        let count = arms.len();
        for (index, (label, bindings, site)) in arms.enumerate() {
            if label == "_" {
                if index + 1 != count || !bindings.is_empty() {
                    return Err(frame
                        .source
                        .error(site, "a wildcard arm must be last and have no bindings"));
                }
                selected.get_or_insert((index, bindings, site));
                break;
            }
            let pattern = self.pattern(&owner, label, bindings, site, frame)?;
            if pattern == tag {
                selected = Some((index, bindings, site));
            }
            if !seen.insert(pattern) {
                return Err(frame.source.error(site, "duplicate match arm"));
            }
        }
        let (index, bindings, site) =
            selected.ok_or_else(|| frame.source.error(span, "non-exhaustive match"))?;
        let scope = frame.child();
        for (name, value) in bindings.iter().zip(payload) {
            if name != "_" {
                frame
                    .source
                    .at(site, scope.env.define(name, value, false, None))?;
            }
        }
        Ok((index, scope))
    }
}
