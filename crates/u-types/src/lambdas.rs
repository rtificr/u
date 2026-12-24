//! Infer only omitted lambda inputs. The declared callback contract is
//! authoritative. An open Python call or ambiguous alternative stays dynamic.
//! This pass reads already checked operands and never evaluates the body twice.
use super::*;
use arguments::{Argument, Origin};
use u_syntax::{Expr, ExprKind};

pub(super) fn implicit(expr: &Expr) -> bool {
    matches!(&expr.kind, ExprKind::Lambda { params, .. }
        if params.iter().any(|p| p.annotation.is_empty()))
}

impl Checker<'_> {
    pub(super) fn complete_lambdas(
        &mut self,
        callee: &Binding,
        args: &mut [Argument],
        pending: &[(usize, &Expr)],
    ) {
        if pending.is_empty() {
            return;
        }
        // The full call is still validated by invoke(), including all
        // argument labels, spreads, projections and callback return types.
        let hints = self.callback_hints(callee, args, pending);
        for (i, expr) in pending {
            let hint = hints.get(i);
            args[*i].value = self.expression_expected(expr, hint);
        }
    }

    fn callback_hints(
        &self,
        callee: &Binding,
        args: &[Argument],
        pending: &[(usize, &Expr)],
    ) -> HashMap<usize, Type> {
        let mut hints = HashMap::new();
        if callee.call_choices.is_some() || matches!(callee.ty, Type::Any | Type::Union(_)) {
            return hints;
        }
        if matches!(callee.policy, Policy::Map | Policy::Filter) {
            if let Some((0, expr)) = pending.first()
                && let ExprKind::Lambda { params, .. } = &expr.kind
                && let Some(hint) = self.stream_hint(callee.policy, args, params.len())
            {
                hints.insert(0, hint);
            }
            return hints;
        }
        // sorted and the extrema project the element of the iterable into
        // their key function. Multiple direct operands are themselves items.
        if matches!(callee.policy, Policy::Sorted | Policy::Extremum) {
            let Some(item) = self.ordering_hint(callee.policy, args) else {
                return hints;
            };
            if item.within_limits() {
                for (i, _) in pending {
                    if args[*i].label.as_deref() == Some("key") {
                        hints.insert(*i, ordering::key_type(item.clone()));
                    }
                }
            }
            return hints;
        }

        let resolved;
        let signature = if matches!(callee.ty, Type::Function { .. }) {
            callee
        } else {
            let Some(binding) = self.callable(&callee.ty) else {
                return hints;
            };
            resolved = binding;
            &resolved
        };
        let Type::Function { params, .. } = &signature.ty else {
            return hints;
        };
        let mut matcher = ArgumentMatcher::for_function(params, &signature.param_specs);
        let mut slots = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            // A positional expansion of unknown width removes the unique
            // slot for following positional arguments, but labels stay usable.
            if matches!(arg.origin, Origin::Open(_) | Origin::Shifted) {
                continue;
            }
            if let Ok(slot) = matcher.next_slot(arg.label.as_deref()) {
                slots.push((slot, i));
            }
        }
        slots.sort_by_key(|(slot, _)| *slot);
        let mut types = HashMap::new();
        if !signature.parameters.is_empty() {
            for callbacks in [false, true] {
                for &(slot, i) in &slots {
                    let expected = &params[slot].1;
                    if expected.has_callable() == callbacks && args[i].value.ty != Type::Any {
                        let actual = args[i].value.stored_type();
                        self.infer(expected, &actual, &signature.parameters, &mut types);
                    }
                }
            }
            for name in &signature.parameters {
                types.entry(name.clone()).or_insert(Type::Any);
            }
        }
        for (slot, i) in slots {
            if let Some(shape) = params[slot].1.function_shape()
                && pending
                    .binary_search_by_key(&i, |(index, _)| *index)
                    .is_ok()
            {
                let hint = shape.substitute(&types);
                if hint.within_limits() {
                    hints.insert(i, hint);
                }
            }
        }
        hints
    }
}
