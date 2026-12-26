//! Native sequence operations retain the defining symbols of their items.
//! Larger inferred tuples require an exact, budget-checked compiler shape.
//! Reuse the existing slots to keep module identity, including in suffixes.
use super::*;
use crate::document::Document;

impl Value {
    pub(super) fn reference(mut value: Ty) -> Ty {
        Rc::make_mut(&mut value).references = value.references.saturating_add(1);
        value
    }

    pub(super) fn deref_once(mut value: Ty) -> Ty {
        if value.references != 0 {
            Rc::make_mut(&mut value).references -= 1;
        }
        value
    }

    /// Keep user-defined operators and Python's reflected protocols on the
    /// usual dispatch path. In particular, an int on the left of repetition
    /// must not invoke the scalar int.mul method for a native sequence.
    pub(super) fn sequence_operator(&self, op: BinaryOp, rhs: Option<&Ty>) -> bool {
        if !matches!(op, BinaryOp::Mul | BinaryOp::Add)
            || self
                .symbol
                .as_ref()
                .is_some_and(|id| !id.0.starts_with("u://stdlib/"))
            || rhs
                .and_then(|v| v.symbol.as_ref())
                .is_some_and(|id| id.0.starts_with("python://"))
        {
            return false;
        }
        let is_sequence = |ty: &Value| matches!(ty.name.as_str(), "Array" | "str" | "tuple");
        is_sequence(self) || rhs.is_some_and(|r| is_sequence(r))
    }
}

impl Query<'_> {
    /// Follow one requested field of a large, checked tuple back to the
    /// original expression. Public checker names lack module provenance,
    /// while a local prefix cannot identify a field near the end.
    pub(super) fn checked_slot<'a>(
        doc: &'a Document,
        source: &Span,
        projection: Projection,
    ) -> Option<&'a Span> {
        let index = doc.index();
        let width = |span: &Span| match doc.types.get(&(span.start, span.end))? {
            Type::Tuple(fields) => Some(fields.len()),
            _ => None,
        };
        let mut size = width(source)?;
        if size <= 64 {
            return None;
        }
        let mut position = match projection {
            Projection::Front(i) if i < size => i,
            Projection::FromEnd(n) => size.checked_sub(n)?,
            _ => return None,
        };
        let mut current = source;
        for _ in 0..32 {
            let next = match index.flow.steps.get(current) {
                Some(Step::Tuple(items)) if items.len() == size => return items.get(position),
                Some(Step::Binary(BinaryOp::Add, left, right)) => {
                    let prefix = width(left)?;
                    if prefix.checked_add(width(right)?)? != size {
                        return None;
                    }
                    if position < prefix {
                        left
                    } else {
                        position -= prefix;
                        right
                    }
                }
                Some(Step::Binary(BinaryOp::Mul, left, right)) => {
                    let (row, count) = if width(left).is_some() {
                        (left, right)
                    } else {
                        (right, left)
                    };
                    let Step::Integer(n) = index.flow.steps.get(count)? else {
                        return None;
                    };
                    let len = width(row)?;
                    if len.checked_mul(usize::try_from(*n).ok()?)? != size {
                        return None;
                    }
                    position = position.checked_rem(len)?;
                    row
                }
                None => {
                    // Follow only ordinary unannotated local bindings. A
                    // reassignment, parameter or import has its own context.
                    let token = index.tokens.get(index.first(current.start))?;
                    if token.span != *current || token.kind != TokenKind::Ident {
                        return None;
                    }
                    let id = index.local(&token.text, current.start)?;
                    let binding = &index.symbols[id];
                    if binding.ty.is_some() || doc.write(id, current.start).is_some() {
                        return None;
                    }
                    let init = binding.initializer.as_ref()?;
                    if width(init)? != size {
                        return None;
                    }
                    init
                }
                _ => return None,
            };
            current = next;
            size = width(next)?;
        }
        None
    }

    pub(super) fn sequence(
        &self,
        doc: &Document,
        span: &Span,
        op: BinaryOp,
        (left, a): (&Span, &Ty),
        (right, b): (&Span, &Ty),
    ) -> Option<Ty> {
        // The compiler rejects non-integer counts, widens dynamic results
        // and enforces its own nested type budget. Never overwrite its
        // decision with a guess from a partially known expression.
        let checked = doc.types.get(&(span.start, span.end));
        if checked.is_some_and(|ty| !matches!(ty, Type::Array(_) | Type::Str | Type::Tuple(_)))
            || [a, b].iter().any(|v| v.references != 0 || v.is_class())
        {
            return None;
        }
        if a.fixed_tuple() && matches!(doc.index().flow.steps.get(span), Some(Step::Compound(..))) {
            // A fixed tuple assignment can only succeed without changing
            // its arity. Invalid writes must not add phantom fields.
            return Some(a.clone());
        }
        // Never allocate from the count alone. In a checked buffer the
        // compiler has already bounded the total number of type nodes.
        // Recovery uses only the editor's usual small tuple budget.
        let allows = |slots: usize| match checked {
            Some(Type::Tuple(fields)) => slots == fields.len(),
            None => slots <= 64,
            _ => false,
        };
        if op == BinaryOp::Add {
            return match (a.name.as_str(), b.name.as_str()) {
                ("str", "str") => Some(a.clone()),
                // Different items need the checker's union. During recovery
                // neither side can stand in for the entire array.
                ("Array", "Array") if Value::same_type(a, b) => Some(a.clone()),
                ("tuple", "tuple")
                    if a.fixed_tuple()
                        && b.fixed_tuple()
                        && allows(a.args.len().checked_add(b.args.len())?) =>
                {
                    Some(Value::new(
                        "tuple",
                        None,
                        a.args.iter().chain(&b.args).cloned().collect(),
                    ))
                }
                _ => None,
            };
        }
        let (sequence, count) = if a.name == "int" {
            (b, left)
        } else if b.name == "int" {
            (a, right)
        } else {
            return None;
        };
        if matches!(sequence.name.as_str(), "Array" | "str") {
            return Some(sequence.clone());
        }
        // Only literal, positive counts establish an exact tuple shape.
        // A zero-slot result is a dynamic empty tuple, distinct from ().
        let Step::Integer(n) = doc.index().flow.steps.get(count)? else {
            return None;
        };
        let slots = sequence.args.len().checked_mul(usize::try_from(*n).ok()?)?;
        if !sequence.fixed_tuple() || slots == 0 || !allows(slots) {
            return None;
        }
        if *n == 1 {
            return Some(sequence.clone());
        }
        let values = sequence.args.iter().cycle().take(slots).cloned().collect();
        Some(Value::new("tuple", None, values))
    }
}
