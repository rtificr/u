//! Expression evaluation, places, flow joins and exhaustive enum patterns.
use super::*;
use patterns::Part;
use u_syntax::{BinaryOp, ComparisonOp, Expr, ExprKind, MatchArm, UnaryOp};

// Delegation supplies Iterator<(K, V)> context instead of a concrete
// dictionary type. A lambda can only appear on the value side.
fn dict_value_hint(expected: Option<&Type>) -> Option<&Type> {
    match expected? {
        Type::Dict(_, value) => Some(value),
        Type::Iterator(row) => {
            if let Type::Tuple(pair) = row.as_ref()
                && let [_, value] = pair.as_slice()
            {
                return Some(value);
            }
            None
        }
        _ => None,
    }
}

impl Checker<'_> {
    pub(super) fn expr(&mut self, e: &Expr) -> Type {
        self.expression(e).ty
    }

    pub(super) fn expression(&mut self, e: &Expr) -> Binding {
        self.expression_expected(e, None)
    }

    pub(super) fn expression_expected(&mut self, expr: &Expr, expected: Option<&Type>) -> Binding {
        self.expression_parts(expr, None, expected)
    }

    // Literal spreads and patterns retain precise element types and callable
    // policies before ordinary array/dictionary inference joins them.
    pub(super) fn expression_parts(
        &mut self,
        e: &Expr,
        parts: Option<&mut Vec<Part>>,
        expected: Option<&Type>,
    ) -> Binding {
        self.checked_expression(e, |this| this.expression_inner(e, parts, expected, None))
    }

    pub(super) fn spread_parts(
        &mut self,
        expr: &Expr,
        parts: &mut Vec<Part>,
        callback: Option<(usize, Type)>,
    ) -> Type {
        self.checked_expression(expr, |this| {
            this.expression_inner(expr, Some(parts), None, callback)
        })
        .ty
    }

    pub(super) fn complete_sequence(&mut self, expr: &Expr, items: Vec<Type>) {
        self.checked_expression(expr, |_| Binding::new(sequence_type(expr, items)));
    }

    pub(super) fn checked_expression(
        &mut self,
        e: &Expr,
        check: impl FnOnce(&mut Self) -> Binding,
    ) -> Binding {
        if self.depth >= 64 {
            self.error(&e.span, "expression nesting limit exceeded");
            return Binding::new(Type::Any);
        }
        self.depth += 1;
        let mut binding = check(self);
        self.depth -= 1;
        if let Some(merged) = self.merge_enum(&binding.ty) {
            binding.ty = merged;
        }
        if !binding.ty.within_limits() {
            self.error(&e.span, "inferred type exceeds the nesting or size limit");
            binding = Binding::new(Type::Any);
        }
        self.record_type(&e.span, &binding);
        binding
    }

    fn host_value(&self, ty: &Type) -> bool {
        match ty {
            Type::Object(id) => self.shapes.get(id).is_some_and(|s| s.foreign),
            Type::Module(id) => self.modules.get(id).is_some_and(|m| m.0.foreign),
            _ => self.foreign_instance(ty),
        }
    }

    fn validate_format(&self, ty: &Type, spec: &str) -> Result<(), String> {
        use u_syntax::format_spec::{self, Kind};
        let kind = match ty {
            Type::Any | Type::Never | Type::Generic(_) => return Ok(()),
            Type::Union(items) => {
                return items
                    .iter()
                    .try_for_each(|item| self.validate_format(item, spec));
            }
            _ if self.host_value(ty) => return Ok(()),
            Type::Int => Kind::Int,
            Type::Float => Kind::Float,
            Type::Str => Kind::Str,
            _ => Kind::Display,
        };
        format_spec::parse(kind, spec).map(|_| ())
    }

    fn merge_enum(&self, ty: &Type) -> Option<Type> {
        // Different constructors of the same immutable enum still admit a
        // single exhaustive match. Keep every possible payload alternative.
        let Type::Union(items) = ty else { return None };
        let Type::Applied(id, args) = items.first()? else {
            return None;
        };
        if self.shapes.get(id)?.kind != Kind::Enum {
            return None;
        }
        let mut joined = args.clone();
        for item in items.iter().skip(1) {
            let Type::Applied(other, args) = item else {
                return None;
            };
            if id != other || joined.len() != args.len() {
                return None;
            }
            for (left, right) in joined.iter_mut().zip(args) {
                *left = std::mem::replace(left, Type::Never).join(right.clone());
            }
        }
        Some(Type::Applied(id.clone(), joined))
    }

    // Check a callback before its parameter kinds, defaults or generic
    // parameters are erased by a container type. An inferred function with
    // named slots retains its calling convention on assignment.
    fn collection_element(
        &mut self,
        expr: &Expr,
        hint: Option<&Type>,
        slots: Option<&mut Vec<Part>>,
    ) -> Type {
        let mut part = if slots.is_some() {
            self.pattern_value(expr, hint)
        } else {
            self.expression_expected(expr, hint).into()
        };
        if let Some(expected @ Type::Function { params, .. }) = hint
            && params.iter().all(|(name, _)| name.is_empty())
            && part.value.ty != Type::Never
        {
            part.value = self.ascribe(expected.clone(), part.value, &expr.span);
        }
        if let Some(slots) = slots {
            let ty = part.value.stored_type();
            slots.push(part);
            ty
        } else {
            part.value.into_storage()
        }
    }

    fn expression_inner(
        &mut self,
        e: &Expr,
        mut parts: Option<&mut Vec<Part>>,
        expected: Option<&Type>,
        callback: Option<(usize, Type)>,
    ) -> Binding {
        let span = &e.span;
        let ty = match &e.kind {
            ExprKind::Int(_) => Type::Int,
            ExprKind::Float(_) => Type::Float,
            ExprKind::Bool(_) => Type::Bool,
            ExprKind::Str(_) => Type::Str,
            ExprKind::Interpolated(parts) => {
                let mut diverges = false;
                for part in parts {
                    if let u_syntax::StringPart::Field {
                        expr,
                        format,
                        format_span,
                    } = part
                    {
                        let ty = self.expr(expr);
                        diverges |= ty == Type::Never;
                        if !format.is_empty()
                            && let Err(message) = self.validate_format(&ty, format)
                        {
                            self.error(format_span.as_ref().unwrap_or(&expr.span), message);
                        }
                    }
                }
                if diverges { Type::Never } else { Type::Str }
            }
            ExprKind::Name(name) => {
                self.suggest_prelude(name, span);
                return self.lookup(name, span);
            }
            ExprKind::Ellipsis => Type::Any,
            ExprKind::Slice { start, stop, step } => self.slice_bounds([start, stop, step], false),
            ExprKind::Array(items) | ExprKind::Tuple(items) => {
                // A tuple materializes one type per slot. Bound repeated
                // hints before copying a large nested callback signature.
                let expected = expected.filter(|hint| {
                    !matches!((&e.kind, hint),
                        (ExprKind::Tuple(_), Type::Iterator(item)) if !item.fits_repeated(items.len()))
                });
                let values = items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let child = match (&e.kind, expected) {
                            (ExprKind::Array(_), Some(Type::Array(ty)))
                            | (_, Some(Type::Iterator(ty))) => Some(ty.as_ref()),
                            // A destructuring pattern can supply a different
                            // callback type for every array literal position.
                            (_, Some(Type::Tuple(types)))
                                if parts.is_some() || matches!(e.kind, ExprKind::Tuple(_)) =>
                            {
                                types.get(index)
                            }
                            _ => None,
                        };
                        self.collection_element(item, child, parts.as_deref_mut())
                    })
                    .collect::<Vec<_>>();
                sequence_type(e, values)
            }
            ExprKind::Dict(entries) => {
                let mut keys = Vec::new();
                let mut values = Vec::new();
                let child = dict_value_hint(expected);
                for (i, (key, value)) in entries.iter().enumerate() {
                    let ty = self.expr(key);
                    if !ty.is_key() {
                        self.error(&key.span, "dictionary keys must be int, bool, or str");
                    }
                    keys.push(ty);
                    if let Some((slot, hint)) = &callback
                        && *slot == i
                        && let Some(slots) = parts.as_deref_mut()
                    {
                        // Apply context only to this callback. Preserve its
                        // inferred result for validation at the call site.
                        let binding = self.expression_expected(value, Some(hint));
                        values.push(binding.stored_type());
                        slots.push(binding.into());
                    } else {
                        values.push(self.collection_element(value, child, parts.as_deref_mut()));
                    }
                }
                if keys.contains(&Type::Never) || values.contains(&Type::Never) {
                    Type::Never
                } else {
                    Type::Dict(Box::new(element_type(keys)), Box::new(element_type(values)))
                }
            }
            ExprKind::Lambda { params, body } => self.lambda(params, body, expected),
            ExprKind::Unary {
                op: UnaryOp::Ref,
                expr,
            } => {
                let place = self.place_binding(expr).into_storage();
                if place == Type::Never {
                    Type::Never
                } else {
                    Type::Ref(Box::new(place))
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                expr,
            } => {
                let ty = match self.expr(expr) {
                    Type::Ref(inner) => *inner,
                    ty @ (Type::Never | Type::Any) => ty,
                    other => {
                        self.error(span, format!("cannot dereference type {other}"));
                        Type::Any
                    }
                };
                return Binding::new(ty).with_const(false);
            }
            ExprKind::Unary { op, expr } => {
                let ty = self.expr(expr);
                self.unary(*op, &ty, span)
            }
            ExprKind::ComparisonChain { first, rest } => self.comparison_chain(first, rest),
            ExprKind::Binary { left, op, right } => {
                let hint = expected.filter(|ty| {
                    matches!(op, BinaryOp::Add | BinaryOp::Mul)
                        && matches!(ty, Type::Array(_) | Type::Tuple(_) | Type::Iterator(_))
                });
                let project = parts.is_some() && matches!(op, BinaryOp::Add | BinaryOp::Mul);
                let (mut a, mut b) = (Vec::new(), Vec::new());
                let lhs = self
                    .expression_parts(left, project.then_some(&mut a), hint)
                    .ty;
                let skip = Self::literal_short_circuit(left, *op);
                // Concatenation consumes a prefix of the expected tuple.
                // A repeated tuple instead reuses its first copy's hints.
                let suffix;
                let right_hint = match (*op, &lhs, hint) {
                    (BinaryOp::Add, Type::Tuple(items), Some(Type::Tuple(fields))) => {
                        suffix =
                            Type::Tuple(fields.get(items.len()..).unwrap_or_default().to_vec());
                        Some(&suffix)
                    }
                    (BinaryOp::Add, Type::Tuple(_) | Type::Array(_), _)
                    | (BinaryOp::Mul, Type::Int, _) => hint,
                    _ => None,
                };
                let rhs =
                    self.reachable_returns(lhs != Type::Never && skip != Some(true), |this| {
                        this.expression_parts(right, project.then_some(&mut b), right_hint)
                            .ty
                    });
                let count = repeat_count(*op, left, right);
                let result = self.binary(*op, &lhs, &rhs, span, count);
                if let Some(slots) = parts {
                    *slots = Part::sequence(*op, (&lhs, a), (&rhs, b), count, &result);
                }
                match skip {
                    Some(true) => Type::Bool,
                    Some(false) if rhs == Type::Never => Type::Never,
                    _ => result,
                }
            }
            ExprKind::Membership {
                needle, container, ..
            } => {
                let value = self.expr(needle);
                let target =
                    self.reachable_returns(value != Type::Never, |this| this.expr(container));
                self.membership(&value, &needle.span, &target, &container.span)
            }
            ExprKind::Assign { target, value } => {
                if let ExprKind::Index {
                    target: receiver,
                    index,
                } = &target.kind
                    && matches!(index.kind, ExprKind::Slice { .. })
                {
                    return self.assign_slice(target, receiver, index, value);
                }
                let target = self.place_binding(target);
                let actual = self.expression_expected(value, Some(&target.ty));
                if actual.ty == Type::Never || target.ty == Type::Never {
                    return Binding::new(Type::Never);
                }
                self.check_assignment(&target, actual, &value.span);
                return target.with_const(true);
            }
            ExprKind::CompoundAssign { target, op, value } => {
                let place = self.place(target);
                let hint =
                    matches!((op, &place), (BinaryOp::Add, Type::Array(_))).then_some(&place);
                let rhs = self.expression_expected(value, hint).ty;
                let count = repeat_count(*op, target, value);
                let result = self.binary(*op, &place, &rhs, span, count);
                if result == Type::Never {
                    return Binding::new(Type::Never);
                }
                // The projected result can be dynamic for an empty or huge
                // repetition, even when its change of arity is certain.
                if matches!(place, Type::Tuple(_))
                    && (matches!((op, &rhs), (BinaryOp::Add, Type::Tuple(_)))
                        || matches!((op, &rhs), (BinaryOp::Mul, Type::Int))
                            && count.is_some_and(|n| n != 1))
                {
                    self.error(
                        &value.span,
                        "compound assignment changes the length of a fixed tuple",
                    );
                } else if matches!(
                    (op, &place, &rhs),
                    (BinaryOp::Mul, Type::Int, Type::Tuple(_))
                ) {
                    // An unknown length still cannot turn a tuple into an int.
                    self.error(&value.span, "expected type int, found a repeated tuple");
                } else {
                    self.require(&place, &result, &value.span);
                }
                place
            }
            ExprKind::Update { target, .. } => {
                let target = self.place(target);
                if !matches!(target, Type::Int | Type::Float | Type::Never | Type::Any) {
                    self.error(span, format!("updates require a number, found {target}"));
                }
                target
            }
            ExprKind::Call { callee, args } => self.call(callee, args, span),
            ExprKind::Index { target, index } => {
                let target = self.expr(target);
                return self.index(deref_once(&target), index, span);
            }
            ExprKind::Member {
                target,
                name,
                qualified: true,
            } => {
                return self.qualified(target, name, span);
            }
            ExprKind::Member { target, name, .. } => {
                let receiver = self.expr(target);
                self.suggest_member(&receiver, name, span);
                return self.member(&receiver, name, span);
            }
            ExprKind::Block(items) => {
                return self.scoped(|this| this.items_expected(items, expected));
            }
            ExprKind::GeneratorBody(items) => {
                if !matches!(self.returns.last(), Some(Returns::Generator(_))) {
                    self.error(span, "generator body outside a generator function");
                }
                self.scoped(|this| this.items(items));
                Type::Unit
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let condition_ty = self.expr(condition);
                self.require_condition(&condition_ty, &condition.span);
                let reachable = condition_ty != Type::Never;
                return self.reachable_returns(reachable, |this| {
                    let yes = this.expression_expected(then_branch, expected);
                    let no = else_branch.as_ref().map_or_else(
                        || Binding::new(Type::Unit),
                        |branch| this.expression_expected(branch, expected),
                    );
                    if reachable {
                        yes.join(no)
                    } else {
                        Binding::new(Type::Never)
                    }
                });
            }
            ExprKind::While { condition, body } => {
                let condition_ty = self.expr(condition);
                self.require_condition(&condition_ty, &condition.span);
                self.reachable_returns(
                    condition_ty != Type::Never && !matches!(condition.kind, ExprKind::Bool(false)),
                    |this| this.loop_body(body),
                );
                if condition_ty == Type::Never {
                    Type::Never
                } else {
                    Type::Unit
                }
            }
            ExprKind::For {
                binding,
                iterable,
                body,
            } => {
                let ty = self.expr(iterable);
                let element = self.iter_element(&ty, &iterable.span);
                self.reachable_returns(ty != Type::Never, |this| {
                    this.scoped(|this| {
                        this.bind_pattern(binding, Binding::new(element), false, None);
                        this.loop_body(body)
                    })
                });
                if ty == Type::Never {
                    Type::Never
                } else {
                    Type::Unit
                }
            }
            ExprKind::Break | ExprKind::Continue => {
                if self.loop_depth == 0 {
                    let keyword = if matches!(e.kind, ExprKind::Break) {
                        "break"
                    } else {
                        "continue"
                    };
                    self.error(span, format!("{keyword} used outside a loop"));
                }
                Type::Never
            }
            ExprKind::Try {
                body,
                handlers,
                finally,
            } => {
                return self.try_expression(body, handlers, finally.as_deref(), expected);
            }
            ExprKind::Raise(value) => {
                self.check_raise(value.as_deref(), span);
                Type::Never
            }
            ExprKind::With {
                manager,
                binding,
                body,
            } => {
                let ty = self.expr(manager);
                self.require_manager(&ty, &manager.span);
                let entered = ty != Type::Never;
                let body_ty = self
                    .reachable_returns(entered, |this| this.managed_body(binding.as_ref(), body));
                if entered { body_ty } else { Type::Never }
            }
            ExprKind::Comprehension {
                kind,
                element,
                clauses,
            } => {
                use u_syntax::ComprehensionKind;
                let hint = match (kind, expected) {
                    (ComprehensionKind::Dict(_), _) => dict_value_hint(expected),
                    (ComprehensionKind::Array, Some(Type::Array(ty)))
                    | (_, Some(Type::Iterator(ty))) => Some(ty.as_ref()),
                    _ => None,
                };
                if matches!(kind, ComprehensionKind::Generator) {
                    // Deferred execution cannot return from the defining function.
                    self.invocation_scope(|checker| {
                        checker.comprehension(kind, element, clauses, hint)
                    })
                } else {
                    self.comprehension(kind, element, clauses, hint)
                }
            }
            ExprKind::Match { value, arms } => {
                return self.match_expression(value, arms, span, expected);
            }
        };
        Binding::new(ty)
    }

    fn comprehension(
        &mut self,
        kind: &u_syntax::ComprehensionKind,
        element: &Expr,
        clauses: &[u_syntax::ComprehensionClause],
        hint: Option<&Type>,
    ) -> Type {
        use u_syntax::ComprehensionKind;
        // A comprehension has no break/continue target. Each clause
        // can see earlier bindings and shadow them in a nested scope.
        let loops = std::mem::take(&mut self.loop_depth);
        let depth = self.scopes.len();
        let mut diverges = false;
        for (i, clause) in clauses.iter().enumerate() {
            let source = self.expr(&clause.iterable);
            if i == 0 {
                diverges = source == Type::Never;
            }
            let item = self.iter_element(&source, &clause.iterable.span);
            self.scopes.push(Scope::default());
            self.bind_pattern(&clause.binding, Binding::new(item), false, None);
            for filter in &clause.filters {
                let condition = self.expr(filter);
                self.require_condition(&condition, &filter.span);
            }
        }
        let key = if let ComprehensionKind::Dict(key) = kind {
            let ty = self.expr(key);
            if !ty.is_key() {
                self.error(&key.span, "dictionary keys must be int, bool, or str");
            }
            Some(ty)
        } else {
            None
        };
        let value = self.collection_element(element, hint, None);
        self.scopes.truncate(depth);
        self.loop_depth = loops;
        // The input may be empty even when every visited element exits.
        let item = |ty| Box::new(if ty == Type::Never { Type::Any } else { ty });
        if diverges {
            Type::Never
        } else if let Some(key) = key {
            Type::Dict(item(key), item(value))
        } else if matches!(kind, ComprehensionKind::Generator) {
            Type::Iterator(item(value))
        } else {
            Type::Array(item(value))
        }
    }

    fn loop_body(&mut self, body: &Expr) {
        self.loop_depth += 1;
        self.expr(body);
        self.loop_depth -= 1;
    }

    fn require_manager(&mut self, ty: &Type, span: &Span) {
        if let Type::Union(items) = ty {
            for item in items {
                self.require_manager(item, span);
            }
        } else if !matches!(ty, Type::Any | Type::Never) && !self.foreign_instance(ty) {
            self.error(
                span,
                format!("with requires a foreign context manager, found {ty}"),
            );
        }
    }

    pub(super) fn require_condition(&mut self, ty: &Type, span: &Span) {
        if let Type::Union(items) = ty {
            for t in items {
                self.require_condition(t, span)
            }
        } else if !self.foreign_instance(ty) {
            self.require(&Type::Bool, ty, span);
        }
    }
    fn place(&mut self, expr: &Expr) -> Type {
        self.place_binding(expr).ty
    }

    pub(super) fn check_assignment(&mut self, target: &Binding, actual: Binding, span: &Span) {
        if target.call_choices.is_some() {
            // Replacing an inferred union slot with one of its alternatives
            // preserves every call promised by the original union.
            self.require(&target.stored_type(), &actual.stored_type(), span);
        } else if matches!(&target.ty, Type::Function { params, .. } if params.iter().all(|(name,_)| name.is_empty()))
        {
            // Explicit fn(...) annotations expose only this positional
            // contract, even if a host callable also accepts keywords.
            self.ascribe(target.ty.clone(), actual, span);
        } else {
            let before = self.errors.len();
            // Two bound get methods can have the same public
            // fn(K) -> any type but different two-argument results.
            if target.dict_value.is_some()
                && matches!(actual.ty, Type::Function { .. })
                && target.dict_value != actual.dict_value
            {
                self.error(
                    span,
                    "assignment changes the dictionary lookup's fallback contract",
                );
            } else if target.policy.stream()
                && target.policy != actual.policy
                && matches!(actual.ty, Type::Function { .. })
            {
                self.error(span, "assignment changes the callable's stream contract");
            } else if matches!(target.policy, Policy::IterableMethod | Policy::DictUpdate)
                && target.policy != actual.policy
                && matches!(actual.ty, Type::Function { .. })
            {
                // A nominal Iterable<T> parameter need not accept arrays,
                // dictionaries or other native sources. Only update also
                // unpacks arbitrary two-item rows as pairs.
                self.error(
                    span,
                    "assignment changes the callable's iterable input contract",
                );
            } else if matches!(target.ty, Type::Function { .. })
                && matches!(actual.ty, Type::Function { .. })
                && target.policy != actual.policy
                && (matches!(target.policy, Policy::Scalar(_))
                    || matches!(actual.policy, Policy::Scalar(_)))
            {
                // A canonical fn(any) signature omits optional arities and
                // operand-dependent results. Don't keep a stale call policy.
                self.error(
                    span,
                    "assignment changes the callable's conversion or numeric contract",
                );
            } else if matches!(target.ty, Type::Function { .. })
                && matches!(actual.ty, Type::Function { .. })
                && (target.param_specs != actual.param_specs
                    || target.call_choices != actual.call_choices)
            {
                self.error(
                    span,
                    "assignment changes the callable's parameter kinds or defaults",
                );
            } else if let (Type::Function { params: a, .. }, Type::Function { params: b, .. }) =
                (&target.ty, &actual.ty)
                && a.iter()
                    .zip(b)
                    .enumerate()
                    .any(|(i, ((left, _), (right, _)))| {
                        // Ordinary parameters have implicit positional-or-named
                        // specs. Keep their labels available to existing calls.
                        !left.is_empty()
                            && !target.policy.positional_only()
                            && (left != right || actual.policy.positional_only())
                            && matches!(
                                target.param_specs.get(i).copied().unwrap_or_default().kind,
                                ParameterKind::KeywordOnly | ParameterKind::PositionalOrNamed
                            )
                    })
            {
                self.error(span, "assignment changes a callable's keyword label");
            }
            if before == self.errors.len() && target.ty.has_callable() {
                // A branch may have the same visible function shape while
                // changing a default, keyword rule or intrinsic contract.
                self.require(&target.stored_type(), &actual.stored_type(), span);
            } else {
                self.require(&target.ty, &actual.ty, span);
            }
        }
    }

    pub(super) fn writable_name(&mut self, name: &str, span: &Span) -> Binding {
        let binding = self.lookup(name, span);
        // lookup returns a constant recovery value for a missing name.
        // Only genuine bindings (including foreign wildcard imports)
        // should produce a constant-target diagnostic.
        if binding.constant
            && (self.value(name).is_some() || self.scopes.iter().any(|s| s.foreign_wildcard))
        {
            self.error(span, "cannot reassign or borrow a constant binding");
        }
        binding
    }

    fn place_binding(&mut self, expr: &Expr) -> Binding {
        if let ExprKind::Name(name) = &expr.kind {
            return self.checked_expression(expr, |this| this.writable_name(name, &expr.span));
        }
        let binding = self.expression(expr);
        if binding.constant {
            self.error(&expr.span, "expression is not a writable place");
        }
        binding
    }

    /// A slice assignment consumes an iterable without treating the slice as
    /// an addressable slot. Use the same read analysis for bounds and spans,
    /// but retain the receiver types: a tuple slice and a host slice can both
    /// read as 'any', while only the host can write.
    fn assign_slice(
        &mut self,
        target: &Expr,
        receiver: &Expr,
        index: &Expr,
        value: &Expr,
    ) -> Binding {
        let mut owner = Type::Never;
        let result = self.checked_expression(target, |this| {
            owner = this.expr(receiver);
            this.index(deref_once(&owner), index, &target.span)
        });
        let source = self.expr(value);
        if source == Type::Never || result.ty == Type::Never {
            return Binding::new(Type::Never);
        }
        let mut element = None;
        let mut check = |ty: &Type| match ty {
            Type::Array(expected) => {
                let actual = element.get_or_insert_with(|| self.iter_element(&source, &value.span));
                self.require(expected, actual, &value.span);
            }
            Type::Str | Type::Tuple(_) => {
                self.error(
                    &target.span,
                    "slice of a string or tuple is not a writable place",
                );
            }
            // A host controls its own payload. The shared index analysis
            // already rejected all receivers that cannot be sliced.
            _ => {}
        };
        match deref_once(&owner) {
            Type::Union(items) => {
                for item in items {
                    check(deref_once(item));
                }
            }
            ty => check(ty),
        }
        result.with_const(true)
    }

    fn slice_bounds(&mut self, bounds: [&Option<Box<Expr>>; 3], native: bool) -> Type {
        let mut result = Type::Any;
        for bound in bounds.into_iter().flatten() {
            let ty = self.expr(bound);
            if native {
                self.require_index(&ty, &bound.span);
            }
            if ty == Type::Never {
                result = Type::Never;
            }
        }
        result
    }

    fn index(&mut self, target: &Type, index: &Expr, span: &Span) -> Binding {
        // Visit the key exactly once, even if the receiver can have several
        // types. A slice must satisfy every reachable native receiver.
        let key = if let ExprKind::Slice { start, stop, step } = &index.kind {
            let native =
                |ty: &Type| matches!(deref_once(ty), Type::Str | Type::Array(_) | Type::Tuple(_));
            let native =
                native(target) || matches!(target, Type::Union(items) if items.iter().any(native));
            let ty = self.slice_bounds([start, stop, step], native);
            if !self.bootstrap {
                self.expr_types.push((index.span.clone(), ty.clone()));
            }
            ty
        } else {
            self.expr(index)
        };
        if key == Type::Never {
            return Binding::new(Type::Never);
        }
        self.index_result(target, index, &key, span)
    }

    fn index_result(&mut self, target: &Type, index: &Expr, key: &Type, span: &Span) -> Binding {
        if let Type::Union(items) = target {
            return items
                .iter()
                .map(|ty| self.index_result(deref_once(ty), index, key, span))
                .reduce(join_access)
                .unwrap_or_else(|| Binding::new(Type::Any));
        }
        if self.foreign_instance(target) {
            return Binding::new(Type::Any).with_const(false);
        }
        if matches!(index.kind, ExprKind::Ellipsis) && !matches!(target, Type::Any | Type::Never) {
            self.error(
                &index.span,
                format!("ellipsis requires a host subscript, found {target}"),
            );
            return Binding::new(Type::Any);
        }
        if matches!(index.kind, ExprKind::Slice { .. }) {
            return match target {
                Type::Array(_) | Type::Str | Type::Never => Binding::new(target.clone()),
                Type::Tuple(_) => Binding::new(Type::Any),
                Type::Any => Binding::new(Type::Any).with_const(false),
                _ => {
                    self.error(span, format!("cannot slice type {target}"));
                    Binding::new(Type::Any)
                }
            };
        }
        if matches!(target, Type::Array(_) | Type::Tuple(_) | Type::Str) {
            self.require_index(key, &index.span);
        }
        match target {
            Type::Array(t) => Binding::new(*t.clone()).with_const(false),
            Type::Dict(k, v) => {
                self.dictionary_key(k, key, &index.span);
                Binding::new(*v.clone()).with_const(false)
            }
            Type::Str => Binding::new(Type::Str),
            Type::Tuple(items) => {
                if let Some(i) = integer_literal(index) {
                    let slot = if i < 0 {
                        usize::try_from(i.unsigned_abs())
                            .ok()
                            .and_then(|n| items.len().checked_sub(n))
                    } else {
                        usize::try_from(i).ok()
                    };
                    if let Some(ty) = slot.and_then(|n| items.get(n)) {
                        return Binding::new(ty.clone());
                    }
                    self.error(&index.span, "tuple index out of range");
                    Binding::new(Type::Any)
                } else {
                    Binding::new(element_type(items.clone()))
                }
            }
            Type::Any | Type::Never => Binding::new(target.clone()).with_const(false),
            _ => {
                self.error(span, format!("cannot index type {target}"));
                Binding::new(Type::Any)
            }
        }
    }

    pub(super) fn dictionary_key(&mut self, expected: &Type, actual: &Type, span: &Span) {
        if !actual.is_key() {
            self.error(span, "dictionary keys must be int, bool, or str");
        }
        self.require(expected, actual, span);
    }

    fn comparison_chain(&mut self, first: &Expr, rest: &[(ComparisonOp, Expr)]) -> Type {
        let mut lhs = self.expr(first);
        let mut left_span = &first.span;
        let mut result = Type::Never;
        let mut reachable = lhs != Type::Never;
        for (i, (op, right)) in rest.iter().enumerate() {
            // Visit each shared operand only once, including when checking
            // unreachable syntax for diagnostics.
            let rhs = self.reachable_returns(reachable, |this| this.expr(right));
            let span = left_span.start..right.span.end;
            let comparison = match op {
                ComparisonOp::Binary(op) => self.binary(*op, &lhs, &rhs, &span, None),
                ComparisonOp::In | ComparisonOp::NotIn => {
                    self.membership(&lhs, left_span, &rhs, &right.span)
                }
            };
            if i + 1 < rest.len() {
                self.require_condition(&comparison, &span);
            }
            if reachable {
                // A false intermediate or the final comparison can produce
                // the result. Divergence cannot erase earlier short circuits.
                reachable = comparison != Type::Never;
                result = result.join(comparison);
            }
            lhs = rhs;
            left_span = &right.span;
        }
        result
    }

    fn membership(
        &mut self,
        needle: &Type,
        needle_span: &Span,
        container: &Type,
        container_span: &Span,
    ) -> Type {
        if *needle == Type::Never || *container == Type::Never {
            return Type::Never;
        }
        match container {
            Type::Union(items) => {
                for item in items {
                    self.membership(needle, needle_span, item, container_span);
                }
            }
            Type::Str => self.require(&Type::Str, needle, needle_span),
            // A dictionary searches keys, even though iteration yields pairs.
            Type::Dict(key, _) => self.dictionary_key(key, needle, needle_span),
            Type::Any => {}
            _ if self.host_value(container) => {}
            _ => {
                let item = self.iter_element(container, container_span);
                if !self.can_search(&item, needle) {
                    self.error(
                        needle_span,
                        format!("cannot search for type {needle} among elements of type {item}"),
                    );
                }
            }
        }
        Type::Bool
    }

    /// Each possible needle must be comparable to a possible item. Searching
    /// a heterogeneous tuple does not require all slots to have the same type.
    fn can_search(&self, item: &Type, needle: &Type) -> bool {
        if let Type::Union(items) = needle {
            return items.iter().all(|value| self.can_search(item, value));
        }
        if matches!(needle, Type::Any) || self.host_value(needle) {
            return true;
        }
        let items = match item {
            Type::Union(items) => items.as_slice(),
            _ => std::slice::from_ref(item),
        };
        let mut comparable = false;
        for item in items {
            if self.host_value(item) {
                comparable = true;
            } else if matches!(item, Type::Named(_) | Type::Applied(..))
                && self.has_operator(item, "Eq")
                && let Some(binding) = self.class_member(item, "eq")
                && let Type::Function { params, .. } = binding.ty
                && let [(_, rhs)] = params.as_slice()
            {
                // Any user-defined comparison may run before a later match.
                // Its argument contract must hold even in a mixed collection.
                if !self.assignable(rhs, needle) {
                    return false;
                }
                comparable = true;
            } else {
                // Native equality compares ints and floats in either direction.
                comparable |= self.assignable(item, needle) || self.assignable(needle, item);
            }
        }
        comparable
    }

    pub(super) fn iter_element(&mut self, ty: &Type, span: &Span) -> Type {
        self.iteration_type(ty).unwrap_or_else(|| {
            self.error(span, format!("value of type {ty} is not iterable"));
            Type::Any
        })
    }

    /// All iteration syntax, including linked functions and their callback
    /// projections, accepts the same set of sequences and protocols.
    pub(super) fn iteration_type(&self, ty: &Type) -> Option<Type> {
        Some(match ty {
            Type::Array(t) | Type::Iterator(t) => *t.clone(),
            Type::Dict(k, v) => Type::Tuple(vec![*k.clone(), *v.clone()]),
            Type::Tuple(items) => element_type(items.clone()),
            Type::Str | Type::Any | Type::Never => ty.clone(),
            _ if self.foreign_instance(ty) => Type::Any,
            Type::Union(choices) => choices.iter().try_fold(Type::Never, |result, t| {
                self.iteration_type(t).map(|item| result.join(item))
            })?,
            Type::Applied(id, args) if id == "Iterable" => args.first()?.clone(),
            _ => {
                for name in ["Iterator", "Iterable"] {
                    if let Some(id) = self.type_id(name)
                        && let Some(args) = self.implementation(ty, &id)
                        && let [element] = args.as_slice()
                    {
                        return Some(element.clone());
                    }
                }
                return None;
            }
        })
    }

    /// A host class can initialize an existing subclass instance. A class
    /// lookup leaves the receiver unbound, while an instance binds it.
    fn host_initializer(&self, ty: &Type) -> Option<Binding> {
        let (id, instance, unbound) = match ty {
            Type::Object(id) if self.shapes.get(id)?.foreign => {
                (id.as_str(), self.instance(id), true)
            }
            _ if self.foreign_instance(ty) => (ty.owner()?, ty.clone(), false),
            _ => return None,
        };
        let mut method = self
            .class_member(&instance, "__init__")
            .or_else(|| self.class_member(&instance, "init"))
            .unwrap_or_else(|| {
                // An omitted initializer leaves the host's remaining argument
                // convention open, just as it does for ordinary construction.
                let mut dynamic = Binding::function(
                    vec![("args".into(), Type::Any), ("kwargs".into(), Type::Any)],
                    Type::Unit,
                    &[],
                    Policy::Ordinary,
                );
                dynamic.param_specs = [ParameterKind::VarPositional, ParameterKind::VarKeyword]
                    .map(|kind| ParameterSpec {
                        kind,
                        optional: false,
                    })
                    .to_vec();
                dynamic
            });
        if unbound {
            let Type::Function { params, .. } = &mut method.ty else {
                return None;
            };
            method.parameters.extend(self.shapes[id].generics.clone());
            method
                .param_specs
                .resize(params.len(), ParameterSpec::default());
            let receiver = if params.iter().any(|(name, _)| name == "self") {
                "<receiver>"
            } else {
                "self"
            };
            params.insert(0, (receiver.into(), instance));
            method.param_specs.insert(
                0,
                ParameterSpec {
                    kind: ParameterKind::PositionalOnly,
                    optional: false,
                },
            );
        }
        Some(method)
    }

    pub(super) fn member(&mut self, ty: &Type, name: &str, span: &Span) -> Binding {
        let ty = deref_once(ty);
        if let Type::Union(items) = ty {
            return items
                .iter()
                .map(|ty| self.member(ty, name, span))
                .reduce(join_access)
                .unwrap_or_else(|| Binding::new(Type::Any));
        }
        if self.opaque_host(ty) {
            return Binding::new(Type::Any).with_const(false);
        }
        if name == "__init__"
            && let Some(init) = self.host_initializer(ty)
        {
            return init;
        }
        match ty {
            Type::Never | Type::Any => return Binding::new(ty.clone()).with_const(false),
            Type::Module(id) => return self.module_member(id, name, span),
            Type::Object(id) => {
                if let Some(shape) = self.shapes.get(id).filter(|s| s.kind == Kind::Enum) {
                    if let Some(variant) = shape.variants.get(name) {
                        return variant.clone();
                    }
                    if let Some(method) = shape.methods.get(name) {
                        let mut signature = method.clone();
                        signature.parameters.extend(shape.generics.clone());
                        return signature;
                    }
                }
            }
            _ => {
                if let Some(owner) = ty.owner()
                    && let Some(shape) = self.shapes.get(owner).filter(|s| s.kind == Kind::Enum)
                {
                    if name == "discriminator"
                        && let Some(discriminator) = &shape.discriminator
                    {
                        return Binding::new(discriminator.clone());
                    }
                    if let Some(method) = shape.methods.get(name) {
                        let mut bound = method.instantiate(&shape.subst(ty));
                        if let Type::Function { params, .. } = &mut bound.ty
                            && let Some((_, receiver)) = params.first()
                            && receiver.owner() == Some(owner)
                            && bound.param_specs.first().is_none_or(|spec| {
                                matches!(
                                    spec.kind,
                                    ParameterKind::PositionalOnly
                                        | ParameterKind::PositionalOrNamed
                                )
                            })
                        {
                            self.require(receiver, ty, span);
                            params.remove(0);
                            if !bound.param_specs.is_empty() {
                                bound.param_specs.remove(0);
                                // The receiver may be the only marked slot.
                                if bound
                                    .param_specs
                                    .iter()
                                    .all(|spec| *spec == ParameterSpec::default())
                                {
                                    bound.param_specs.clear();
                                }
                            }
                            return bound;
                        }
                        self.error(
                            span,
                            format!("enum function `{name}` has no instance receiver"),
                        );
                        return Binding::new(Type::Any);
                    }
                } else if let Some(binding) = self.class_member(ty, name) {
                    return binding;
                }
            }
        }
        self.error(span, format!("{ty} has no member `{name}`"));
        Binding::new(Type::Any)
    }

    fn pattern_tag(&mut self, ty: &Type, arm: &MatchArm) -> String {
        let mut parts = arm.tag.split('.');
        let first = parts.next().unwrap_or_default();
        let Some(mut binding) = self.value(first).cloned() else {
            // The matched owner also supplies its own unqualified variants.
            // They need not have been imported into the caller's scope.
            return arm.tag.clone();
        };
        for name in parts {
            binding = self.member(&binding.ty, name, &arm.span);
        }
        if let Some((owner, tag)) = binding.variant {
            if ty.owner().is_some_and(|id| id != owner) {
                self.error(
                    &arm.span,
                    format!("pattern `{}` does not belong to {ty}", arm.tag),
                );
            }
            tag
        } else {
            if binding.ty != Type::Any {
                self.error(
                    &arm.span,
                    format!(
                        "pattern `{}` does not belong to an enum variant of {ty}",
                        arm.tag
                    ),
                );
            }
            arm.tag.rsplit('.').next().unwrap_or_default().into()
        }
    }

    fn match_expression(
        &mut self,
        value: &Expr,
        arms: &[MatchArm],
        span: &Span,
        expected: Option<&Type>,
    ) -> Binding {
        let ty = self.expr(value);
        let shape = ty
            .owner()
            .and_then(|id| self.shapes.get(id))
            .filter(|s| s.kind == Kind::Enum)
            .cloned();
        if shape.is_none() && !matches!(ty, Type::Any | Type::Never) {
            self.error(&value.span, format!("match requires an enum, found {ty}"));
        }
        let mut seen = HashSet::new();
        let mut result = Binding::new(Type::Never);
        let mut catch_all = false;
        for (index, arm) in arms.iter().enumerate() {
            if arm.tag == "_" {
                if index + 1 != arms.len() || catch_all || !arm.bindings.is_empty() {
                    self.error(
                        &arm.span,
                        "a wildcard arm must be last and have no bindings",
                    );
                }
                catch_all = true;
                result = result.join(self.expression_expected(&arm.body, expected));
                continue;
            }
            let tag = self.pattern_tag(&ty, arm);
            if !seen.insert(tag.clone()) {
                self.error(&arm.span, format!("duplicate match arm `{tag}`"));
            }
            let mut fields = Vec::new();
            if let Some(shape) = &shape {
                if let Some(variant) = shape.variants.get(&tag) {
                    if let Type::Function { params, .. } = variant.instantiate(&shape.subst(&ty)).ty
                    {
                        fields = params.into_iter().map(|(_, field)| field).collect();
                    }
                    if fields.len() != arm.bindings.len() {
                        self.error(
                            &arm.span,
                            format!(
                                "variant `{tag}` expects {} pattern bindings, found {}",
                                fields.len(),
                                arm.bindings.len()
                            ),
                        );
                    }
                } else {
                    self.error(&arm.span, format!("unknown variant `{tag}` for {ty}"));
                }
            }
            let branch = self.scoped(|this| {
                for (i, name) in arm.bindings.iter().enumerate() {
                    if name == "_" {
                        continue;
                    }
                    let binding = Binding::new(fields.get(i).cloned().unwrap_or(Type::Any));
                    this.bind(name, binding, &arm.span);
                }
                this.expression_expected(&arm.body, expected)
            });
            result = result.join(branch);
        }
        if let Some(shape) = shape {
            let missing = shape
                .variants
                .keys()
                .filter(|t| !seen.contains(t.as_str()))
                .cloned()
                .collect::<Vec<_>>();
            if !missing.is_empty() && !catch_all {
                self.error(
                    span,
                    format!(
                        "non-exhaustive match on {ty}, missing {}",
                        missing.join(", ")
                    ),
                );
            }
        }
        if arms.is_empty() {
            self.error(span, "match requires at least one arm");
        }
        if ty == Type::Never {
            Binding::new(Type::Never)
        } else {
            result
        }
    }

    fn unary(&mut self, op: UnaryOp, receiver: &Type, span: &Span) -> Type {
        if self.foreign_instance(receiver) {
            return Type::Any;
        }
        if let Type::Union(choices) = receiver {
            return choices.iter().fold(Type::Never, |result, t| {
                result.join(self.unary(op, t, span))
            });
        }
        if matches!(receiver, Type::Any | Type::Never) {
            return receiver.clone();
        }
        let (protocol, member) = match op {
            UnaryOp::Neg => ("Neg", "neg"),
            UnaryOp::Not => ("Not", "not"),
            UnaryOp::Invert => ("Invert", "invert"),
            UnaryOp::Ref | UnaryOp::Deref => unreachable!("place operation handled earlier"),
        };
        self.operator(receiver, protocol, member, None, span)
    }

    fn can_short_circuit(&self, ty: &Type) -> bool {
        match ty {
            Type::Union(types) => types.iter().any(|ty| self.can_short_circuit(ty)),
            Type::Generic(_) => true,
            // A Python nominal contract can accept a native bool, e.g.
            // builtins.bool itself or an alias of one of its base classes.
            _ => self.foreign_instance(ty) || self.assignable(ty, &Type::Bool),
        }
    }

    fn binary(
        &mut self,
        op: BinaryOp,
        lhs: &Type,
        rhs: &Type,
        span: &Span,
        count: Option<i64>,
    ) -> Type {
        use BinaryOp::*;
        if *lhs == Type::Never {
            return Type::Never;
        }
        if *rhs == Type::Never {
            // Only a native boolean can skip a diverging right operand.
            return if matches!(op, And | Or) && self.can_short_circuit(lhs) {
                Type::Bool
            } else {
                Type::Never
            };
        }
        if self.foreign_instance(lhs)
            || self.foreign_instance(rhs)
            || matches!(lhs, Type::Any)
            || matches!(rhs, Type::Any)
        {
            return Type::Any;
        }
        if matches!(lhs, Type::Union(_)) || matches!(rhs, Type::Union(_)) {
            return self.binary_alternatives(op, lhs, rhs, span, count);
        }
        if !matches!(op, BitAnd | BitOr | BitXor | Shl | Shr)
            && matches!(lhs, Type::Int | Type::Float)
            && matches!(rhs, Type::Int | Type::Float)
            && lhs != rhs
        {
            return self.binary(op, &Type::Float, &Type::Float, span, None);
        }
        // Native sequence operators do not change primitive method
        // contracts (in particular int.mul still requires an int).
        match (op, lhs, rhs) {
            (Add, Type::Array(left), Type::Array(right)) => {
                return Type::Array(Box::new(left.as_ref().clone().join(*right.clone())));
            }
            (Add, Type::Tuple(left), Type::Tuple(right)) => {
                return Type::bounded_tuple(left.iter().chain(right).cloned().map(Some))
                    .unwrap_or(Type::Any);
            }
            (Mul, sequence @ (Type::Str | Type::Array(_)), Type::Int)
            | (Mul, Type::Int, sequence @ (Type::Str | Type::Array(_))) => {
                return sequence.clone();
            }
            (Mul, Type::Tuple(fields), Type::Int) | (Mul, Type::Int, Type::Tuple(fields)) => {
                return Type::repeat_tuple(fields, count);
            }
            (Mul, Type::Tuple(_) | Type::Array(_) | Type::Str, other)
            | (Mul, other, Type::Tuple(_) | Type::Array(_) | Type::Str)
                if !self.has_operator(lhs, "Mul") || matches!(lhs, Type::Float) =>
            {
                self.error(
                    span,
                    format!("sequence repetition requires an int count, found {other}"),
                );
                return Type::Any;
            }
            _ => {}
        }
        let (protocol, member) = match op {
            Add => ("Add", "add"),
            Sub => ("Sub", "sub"),
            Mul => ("Mul", "mul"),
            Div => ("Div", "div"),
            FloorDiv => ("FloorDiv", "floorDiv"),
            BitAnd => ("BitAnd", "bitAnd"),
            BitOr => ("BitOr", "bitOr"),
            BitXor => ("BitXor", "bitXor"),
            Shl => ("Shl", "shl"),
            Shr => ("Shr", "shr"),
            Rem => ("Rem", "rem"),
            MatMul => ("MatMul", "matMul"),
            Pow => ("Pow", "pow"),
            Eq | Ne => ("Eq", "eq"),
            Lt => ("Ord", "lt"),
            Le => ("Ord", "le"),
            Gt => ("Ord", "gt"),
            Ge => ("Ord", "ge"),
            And => ("And", "and"),
            Or => ("Or", "or"),
        };
        if matches!(op, Eq | Ne)
            && !self.has_operator(lhs, "Eq")
            && (self.assignable(lhs, rhs) || self.assignable(rhs, lhs))
        {
            return Type::Bool;
        }
        self.operator(lhs, protocol, member, Some(rhs), span)
    }

    fn binary_alternatives(
        &mut self,
        op: BinaryOp,
        lhs: &Type,
        rhs: &Type,
        span: &Span,
        count: Option<i64>,
    ) -> Type {
        fn choices(ty: &Type) -> &[Type] {
            match ty {
                Type::Union(items) => items,
                _ => std::slice::from_ref(ty),
            }
        }
        // A tuple expansion can fit on its own while the product of all
        // alternatives does not. Share one budget and keep checking other
        // operators for diagnostics even after losing the exact shape.
        let mut budget = model::TYPE_NODE_LIMIT - 1;
        let mut result = Type::Never;
        let mut overflow = false;
        for a in choices(lhs) {
            for b in choices(rhs) {
                let projects = matches!(
                    (op, a, b),
                    (BinaryOp::Add, Type::Tuple(_), Type::Tuple(_))
                        | (BinaryOp::Mul, Type::Tuple(_), Type::Int)
                        | (BinaryOp::Mul, Type::Int, Type::Tuple(_))
                );
                if projects && overflow {
                    continue;
                }
                let item = self.binary(op, a, b, span, count);
                if projects && !item.fits_child(&mut budget) {
                    overflow = true;
                    result = Type::Any;
                } else if !overflow {
                    result = result.join(item);
                }
            }
        }
        result
    }

    fn has_operator(&self, ty: &Type, protocol: &str) -> bool {
        self.lineage(ty).any(|(_, shape)| {
            shape
                .implementations
                .keys()
                .any(|id| source_name(id) == protocol)
        })
    }
    fn operator(
        &mut self,
        lhs: &Type,
        protocol: &str,
        member: &str,
        rhs: Option<&Type>,
        span: &Span,
    ) -> Type {
        if self.has_operator(lhs, protocol)
            && let Some(binding) = self.class_member(lhs, member)
            && let Type::Function { params, result } = binding.ty
        {
            match (params.as_slice(), rhs) {
                ([], None) => {}
                ([(_, expected)], Some(actual)) => self.require(expected, actual, span),
                _ => {
                    self.error(
                        span,
                        format!("invalid operator signature `{protocol}.{member}`"),
                    );
                    return Type::Any;
                }
            }
            if matches!(protocol, "Eq" | "Ord") && *result != Type::Bool {
                self.error(
                    span,
                    format!("operator `{protocol}.{member}` must return bool"),
                );
                return Type::Bool;
            }
            return *result;
        }
        self.error(
            span,
            format!("type {lhs} does not implement `{protocol}.{member}`"),
        );
        Type::Any
    }
}

// A union receiver can be written through only if every branch exposes
// the same writable contract. Otherwise the projection is read-only.
fn join_access(left: Binding, right: Binding) -> Binding {
    if left == right {
        left
    } else {
        left.join(right)
    }
}

fn sequence_type(expr: &Expr, values: Vec<Type>) -> Type {
    if values.contains(&Type::Never) {
        Type::Never
    } else if matches!(expr.kind, ExprKind::Array(_)) {
        Type::Array(Box::new(element_type(values)))
    } else if values.is_empty() {
        Type::Unit
    } else {
        Type::Tuple(values)
    }
}

fn element_type(items: Vec<Type>) -> Type {
    items.into_iter().reduce(Type::join).unwrap_or(Type::Any)
}
fn repeat_count(op: BinaryOp, left: &Expr, right: &Expr) -> Option<i64> {
    if op == BinaryOp::Mul {
        integer_literal(left).or_else(|| integer_literal(right))
    } else {
        None
    }
}

fn integer_literal(expr: &Expr) -> Option<i64> {
    match &expr.kind {
        ExprKind::Int(value) => Some(*value),
        ExprKind::Unary {
            op: UnaryOp::Neg,
            expr,
        } => integer_literal(expr)?.checked_neg(),
        _ => None,
    }
}
pub(super) fn deref_once(ty: &Type) -> &Type {
    match ty {
        Type::Ref(inner) => inner,
        other => other,
    }
}
