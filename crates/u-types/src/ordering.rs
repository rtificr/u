//! Sorting and reversing use ordinary element inference with stricter
//! input requirements. Apply the same rules to first-class callbacks.
use super::*;

impl Policy {
    pub(super) fn iterates(self) -> bool {
        matches!(
            self,
            Self::Iteration | Self::Enumerate | Self::Batched | Self::Sorted | Self::Reversed
        )
    }

    pub(super) fn check_items(
        self,
        source: &Type,
        item: &Type,
        keyed: bool,
    ) -> Result<(), &'static str> {
        match self {
            Self::Reversed if !sequence(source) => Err("reversed expects an array, tuple or str"),
            Self::Sorted if !keyed && !ordered(item) => {
                Err("sorted needs numeric, str or bool elements or an explicit key")
            }
            _ => Ok(()),
        }
    }
}

fn sequence(ty: &Type) -> bool {
    match ty {
        Type::Array(_) | Type::Tuple(_) | Type::Str | Type::Any | Type::Never => true,
        Type::Union(items) => items.iter().all(sequence),
        _ => false,
    }
}

pub(super) fn ordered(ty: &Type) -> bool {
    fn fits(ty: &Type, group: &[Type]) -> bool {
        match ty {
            Type::Any | Type::Never => true,
            Type::Union(items) => items.iter().all(|item| fits(item, group)),
            _ => group.contains(ty),
        }
    }
    fits(ty, &[Type::Int, Type::Float]) || fits(ty, &[Type::Str]) || fits(ty, &[Type::Bool])
}

pub(super) fn ordered_result(callback: &Type) -> bool {
    match callback {
        Type::Function { result, .. } => ordered(result),
        Type::Union(items) => items.iter().all(ordered_result),
        _ => true, // Dynamic or already rejected as non-callable.
    }
}

pub(super) fn key_type(item: Type) -> Type {
    Type::Function {
        params: vec![(String::new(), item)],
        result: Box::new(Type::Any),
    }
}

impl Binding {
    pub(super) fn sort_keywords(&mut self, item: Type) {
        let Type::Function { params, .. } = &mut self.ty else {
            return;
        };
        // A bound array has already fixed T. Record any need for a key in
        // its signature so aliases, spreads and positional fn projections
        // all enforce it. sorted(items) infers T later, at invocation.
        let key_optional = self.policy == Policy::Sorted || ordered(&item);
        self.param_specs = vec![
            ParameterSpec {
                kind: ParameterKind::PositionalOnly,
                optional: false,
            };
            params.len()
        ];
        params.push(("key".into(), key_type(item)));
        params.push(("reverse".into(), Type::Bool));
        let keyword = ParameterSpec {
            kind: ParameterKind::KeywordOnly,
            optional: true,
        };
        self.param_specs.extend([
            ParameterSpec {
                optional: key_optional,
                ..keyword
            },
            keyword,
        ]);
    }
}
