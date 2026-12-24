//! Each positional zip source determines a different field of the row.
//! The fixed pair in the linked core is only the canonical two-input case.
use super::*;
use arguments::{Argument, Origin};
use u_syntax::Spread;

impl Binding {
    pub(super) fn zip_signature() -> Self {
        // Iterable inputs use the loop protocol, not nominal coercion.
        let mut zip = Self::function(
            vec![
                ("iterables".into(), Type::Any),
                ("strict".into(), Type::Bool),
            ],
            Type::Iterator(Box::new(Type::Any)),
            &[],
            Policy::Zip,
        );
        zip.param_specs = vec![
            ParameterSpec {
                kind: ParameterKind::VarPositional,
                optional: false,
            },
            ParameterSpec {
                kind: ParameterKind::KeywordOnly,
                optional: true,
            },
        ];
        zip
    }

    pub(super) fn zip_callback(checker: &Checker<'_>, inputs: &[(String, Type)]) -> Option<Self> {
        let items = inputs.iter().map(|(_, ty)| checker.iteration_type(ty));
        let output = Type::Iterator(Box::new(Type::bounded_tuple(items)?));
        let callback = Self::function(inputs.to_vec(), output, &[], Policy::Positional);
        callback.ty.within_limits().then_some(callback)
    }
}

impl Checker<'_> {
    pub(super) fn zip_result(&mut self, args: &[Argument]) -> Type {
        let open = Origin::Open(Spread::Positional);
        let items = args
            .iter()
            .filter(|arg| arg.positional() || arg.origin == open)
            .map(|arg| self.iter_element(&arg.value.ty, &arg.span));
        let row = if args.iter().any(|arg| arg.origin == open) {
            // Even when the tuple width is dynamic, all explicit inputs
            // and the element type of each spread still need validation.
            items.for_each(drop);
            Type::Any
        } else {
            Type::bounded_tuple(items.map(Some)).unwrap_or(Type::TooComplex)
        };
        Type::Iterator(Box::new(row))
    }
}
