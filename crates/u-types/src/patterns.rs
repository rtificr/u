//! Pattern projection runs after the input expression has been checked
//! exactly once. Tuples have a fixed shape. The runtime checks the length of
//! collections and iterators whose cardinality depends on their values.
use super::*;
use u_syntax::{BinaryOp, BindingPattern, Expr, ExprKind};

/// The value before joining array elements. Keep nested literal slots for
/// an exact pattern such as `let (id, (name, n)) = (1, ["x", 2])`.
#[derive(Clone)]
pub(super) struct Part {
    pub value: Binding,
    pub nested: Option<Vec<Part>>,
}

impl From<Binding> for Part {
    fn from(value: Binding) -> Self {
        Self {
            value,
            nested: None,
        }
    }
}

impl Part {
    // Array element types are joined. Charge nested literal slots as well
    // as the outer type, so repeated arrays cannot multiply hidden metadata.
    fn fits(&self, budget: &mut usize) -> bool {
        self.value.ty.fits_child(budget)
            && self
                .nested
                .as_ref()
                .is_none_or(|parts| parts.iter().all(|p| p.fits(budget)))
    }

    /// Carry calling conventions through an immediate spread or unpack.
    /// Once a sequence escapes into a binding only its ordinary type remains.
    pub(super) fn sequence(
        op: BinaryOp,
        (lhs, mut left): (&Type, Vec<Self>),
        (rhs, mut right): (&Type, Vec<Self>),
        count: Option<i64>,
        result: &Type,
    ) -> Vec<Self> {
        if left.is_empty() && right.is_empty() {
            return Vec::new();
        }
        let (parts, copies) = match (op, lhs, rhs, result) {
            (BinaryOp::Add, Type::Tuple(a), Type::Tuple(b), Type::Tuple(_)) => {
                // Either operand can itself be a tuple variable.
                for (slots, fields) in [(&mut left, a), (&mut right, b)] {
                    if slots.is_empty() {
                        slots.extend(fields.iter().cloned().map(|ty| Binding::new(ty).into()));
                    }
                }
                left.extend(right);
                (left, Some(1))
            }
            (BinaryOp::Mul, _, Type::Int, Type::Tuple(_) | Type::Array(_)) => (left, count),
            (BinaryOp::Mul, Type::Int, _, Type::Tuple(_) | Type::Array(_)) => (right, count),
            _ => return Vec::new(),
        };
        let Some(n) = copies
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0)
        else {
            return Vec::new();
        };
        if parts.is_empty() || n == 1 {
            return parts;
        }
        let mut budget = (model::TYPE_NODE_LIMIT - 1) / n;
        if !parts.iter().all(|part| part.fits(&mut budget)) {
            return Vec::new();
        }
        // Each slot consumed at least one budget unit.
        parts
            .iter()
            .cycle()
            .take(parts.len() * n)
            .cloned()
            .collect()
    }
}

#[derive(Clone, Copy)]
enum Action {
    Declare { constant: bool },
    Assign,
}

impl Checker<'_> {
    pub(super) fn pattern_value(&mut self, expr: &Expr, expected: Option<&Type>) -> Part {
        let literal = matches!(expr.kind, ExprKind::Array(_) | ExprKind::Tuple(_));
        let sequence = matches!(
            expr.kind,
            ExprKind::Binary {
                op: BinaryOp::Add | BinaryOp::Mul,
                ..
            }
        );
        let mut nested = (literal || sequence).then(Vec::new);
        let value = self.expression_parts(expr, nested.as_mut(), expected);
        let nested = nested.filter(|items| literal || !items.is_empty());
        Part { value, nested }
    }

    pub(super) fn bind_pattern(
        &mut self,
        pattern: &BindingPattern,
        value: Binding,
        constant: bool,
        literal: Option<Vec<Part>>,
    ) {
        self.project_pattern(pattern, value, Action::Declare { constant }, literal);
    }

    pub(super) fn assign_pattern(&mut self, pattern: &BindingPattern, rhs: &Expr) -> Type {
        let expected = self.assignment_context(pattern, Some(rhs));
        let input = self.pattern_value(rhs, expected.as_ref());
        let escapes = input.value.ty == Type::Never;
        self.project_pattern(pattern, input.value, Action::Assign, input.nested);
        if escapes { Type::Never } else { Type::Unit }
    }

    // Read only lexical type information here. The RHS is checked once,
    // with slot-specific context for omitted lambda parameter annotations.
    fn assignment_context(&self, pattern: &BindingPattern, rhs: Option<&Expr>) -> Option<Type> {
        match pattern {
            BindingPattern::Name(name, _) | BindingPattern::Rest { name, .. } => {
                let ty = self
                    .value(name)
                    .filter(|v| name != "_" && !v.constant)
                    .map(|v| &v.ty)?;
                let ty = match (pattern, ty) {
                    (BindingPattern::Rest { .. }, Type::Array(item)) => item.as_ref(),
                    _ => ty,
                };
                Some(ty.clone())
            }
            BindingPattern::Tuple(parts, _) => {
                let items = match rhs.map(|expr| &expr.kind) {
                    Some(ExprKind::Array(items) | ExprKind::Tuple(items)) => Some(items),
                    _ => None,
                };
                let middle = if parts
                    .iter()
                    .any(|p| matches!(p, BindingPattern::Rest { .. }))
                {
                    (items?.len() + 1).checked_sub(parts.len())?
                } else {
                    0
                };
                let slots = parts.iter().flat_map(|part| {
                    let n = if matches!(part, BindingPattern::Rest { .. }) {
                        middle
                    } else {
                        1
                    };
                    std::iter::repeat_n(part, n)
                });
                Type::bounded_tuple(slots.enumerate().map(|(index, part)| {
                    let child = items.and_then(|items| items.get(index));
                    Some(self.assignment_context(part, child).unwrap_or(Type::Any))
                }))
            }
        }
    }

    fn project_pattern(
        &mut self,
        pattern: &BindingPattern,
        value: Binding,
        action: Action,
        literal: Option<Vec<Part>>,
    ) {
        match pattern {
            BindingPattern::Name(name, span)
            | BindingPattern::Rest {
                name,
                name_span: span,
                ..
            } => {
                let value = if matches!(pattern, BindingPattern::Rest { .. }) {
                    // Delay wrapping until every tuple alternative has contributed
                    // its middle items. An empty alternative adds no type evidence.
                    let item = if value.ty == Type::Never {
                        Type::Any
                    } else {
                        value.into_storage()
                    };
                    let ty = Type::Array(Box::new(item));
                    if ty.within_limits() {
                        Binding::new(ty)
                    } else {
                        self.error(span, "rest binding exceeds the inferred type size limit");
                        Binding::new(Type::Array(Box::new(Type::Any)))
                    }
                } else {
                    value
                };
                match action {
                    Action::Declare { constant } => {
                        self.record_type(span, &value);
                        self.bind(name, value.with_const(constant), span);
                    }
                    Action::Assign => {
                        let target = self.writable_name(name, span);
                        if !self.bootstrap {
                            // A dynamic slot stays dynamic after the write.
                            // Report its projected value at this occurrence.
                            let ty = if !target.constant
                                && target.ty == Type::Any
                                && value.ty != Type::Never
                            {
                                &value.ty
                            } else {
                                &target.ty
                            };
                            self.expr_types.push((span.clone(), ty.public()));
                        }
                        if !target.constant && value.ty != Type::Never {
                            self.check_assignment(&target, value, span);
                        }
                    }
                }
            }
            BindingPattern::Tuple(items, span) => {
                let rest = items
                    .iter()
                    .position(|part| matches!(part, BindingPattern::Rest { .. }));
                let parts = match literal {
                    Some(parts) if value.ty != Type::Unit => {
                        self.fixed_parts(parts, items.len(), rest, span)
                    }
                    _ => self.project(&value.ty, items.len(), rest, span),
                };
                for (item, part) in items.iter().zip(parts) {
                    if !matches!(item, BindingPattern::Name(name, _) | BindingPattern::Rest {name,..} if name == "_")
                    {
                        self.project_pattern(item, part.value, action, part.nested);
                    }
                }
            }
        }
    }

    /// Keep the exact prefix and suffix, including nested literal slots and
    /// callable parameter conventions. Only the rest items are joined.
    fn fixed_parts(
        &mut self,
        mut parts: Vec<Part>,
        count: usize,
        rest: Option<usize>,
        span: &Span,
    ) -> Vec<Part> {
        let required = count - usize::from(rest.is_some());
        if parts.len() < required || (rest.is_none() && parts.len() != count) {
            let qualifier = if rest.is_some() { "at least " } else { "" };
            self.error(
                span,
                format!(
                    "unpacking expects {qualifier}{required} values, found {}",
                    parts.len()
                ),
            );
            parts.resize_with(required, || Binding::new(Type::Any).into());
        }
        if let Some(start) = rest {
            let end = start + (parts.len() - required);
            let item = parts
                .drain(start..end)
                .fold(Type::Never, |ty, part| ty.join(part.value.into_storage()));
            parts.insert(start, Binding::new(item).into());
        }
        parts
    }

    fn project(&mut self, ty: &Type, count: usize, rest: Option<usize>, span: &Span) -> Vec<Part> {
        match ty {
            Type::Tuple(items) => {
                let parts = items
                    .iter()
                    .cloned()
                    .map(|ty| Binding::new(ty).into())
                    .collect();
                self.fixed_parts(parts, count, rest, span)
            }
            Type::Union(choices) => {
                let mut parts = vec![Binding::new(Type::Never); count];
                for choice in choices {
                    let alternatives = self.project(choice, count, rest, span);
                    for (slot, part) in parts.iter_mut().zip(alternatives) {
                        *slot = std::mem::replace(slot, Binding::new(Type::Never)).join(part.value);
                    }
                }
                parts.into_iter().map(Part::from).collect()
            }
            _ => {
                let mut item = self.iter_element(ty, span);
                if !item.fits_repeated(count) {
                    self.error(span, "unpacking would exceed the inferred type size limit");
                    item = Type::Any;
                }
                (0..count)
                    .map(|_| Binding::new(item.clone()).into())
                    .collect()
            }
        }
    }
}
