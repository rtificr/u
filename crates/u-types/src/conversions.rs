//! Explicit conversion and absolute value use the same input rules for
//! a direct call, an alias, and a positional callback projection.
use super::*;
use arguments::{Argument, Origin};
use u_syntax::Spread;

impl ScalarBuiltin {
    fn has_base(self, args: &[Argument]) -> bool {
        self == Self::Int
            && (args.iter().any(|a| a.label.as_deref() == Some("base"))
                || args.iter().filter(|a| a.positional()).nth(1).is_some())
    }

    /// Starting from the linked one-argument signature, expose only the
    /// optional base by name. A supplied base makes the value mandatory.
    pub(super) fn call_specs(
        self,
        params: &mut Vec<(String, Type)>,
        args: &[Argument],
    ) -> Vec<ParameterSpec> {
        let mut specs = vec![ParameterSpec {
            kind: ParameterKind::PositionalOnly,
            optional: self != Self::Abs && !self.has_base(args),
        }];
        if self == Self::Int {
            params.push(("base".into(), Type::Int));
            specs.push(ParameterSpec {
                optional: true,
                ..ParameterSpec::default()
            });
        }
        specs
    }

    fn result(self, checker: &Checker<'_>, ty: &Type, based: bool) -> Option<Type> {
        if let Type::Union(items) = ty {
            return items.iter().try_fold(Type::Never, |joined, item| {
                Some(joined.join(self.result(checker, item, based)?))
            });
        }
        let dynamic = matches!(ty, Type::Any | Type::Never) || checker.foreign_instance(ty);
        let number = matches!(ty, Type::Int | Type::Float);
        let convertible = number || matches!(ty, Type::Bool | Type::Str) || dynamic;
        match self {
            Self::Int if based => (ty == &Type::Str || dynamic).then_some(Type::Int),
            Self::Int => convertible.then_some(Type::Int),
            Self::Float => convertible.then_some(Type::Float),
            Self::Bool => Some(Type::Bool),
            Self::Str => Some(Type::Str),
            Self::Abs if number => Some(ty.clone()),
            Self::Abs => dynamic.then_some(Type::Any),
        }
    }

    pub(super) fn call_result(
        self,
        checker: &mut Checker<'_>,
        args: &[Argument],
        default: Type,
    ) -> Type {
        // The ordinary matcher checks labels, arity and the base. In a
        // successful unary call any fixed argument must occupy the first
        // slot. With only open spreads, any of them may supply that value.
        if matches!(self, Self::Bool | Self::Str) {
            return default;
        }
        let inputs = args
            .iter()
            .find(|arg| arg.positional())
            .map_or(args, std::slice::from_ref);
        let based = self.has_base(args);
        let mut result = Type::Never;
        for arg in inputs {
            if !arg.positional() && arg.origin != Origin::Open(Spread::Positional) {
                continue;
            }
            let ty = &arg.value.ty;
            let Some(output) = self.result(checker, ty, based) else {
                let reason = match self {
                    Self::Int if based => "int with an explicit base expects a string",
                    Self::Int => "int expects int, float, bool, str or a foreign value",
                    Self::Float => "float expects int, float, bool, str or a foreign value",
                    Self::Abs => "abs expects int, float or a foreign value",
                    Self::Bool | Self::Str => unreachable!(),
                };
                checker.error(&arg.span, format!("{reason}, found {ty}"));
                return default;
            };
            result = result.join(output);
        }
        if result == Type::Never {
            default
        } else {
            result
        }
    }

    pub(super) fn callback(
        self,
        checker: &Checker<'_>,
        inputs: &[(String, Type)],
    ) -> Option<Binding> {
        let result = match inputs {
            [] if self != Self::Abs => self.result(checker, &Type::Any, false)?,
            [(_, input)] => self.result(checker, input, false)?,
            [(_, input), (_, base)] if self == Self::Int && accepts_base(checker, base) => {
                self.result(checker, input, true)?
            }
            _ => return None,
        };
        let binding = Binding::function(inputs.to_vec(), result, &[], Policy::Positional);
        binding.ty.within_limits().then_some(binding)
    }
}

// The runtime uses a host's lossless integer index protocol for the base.
fn accepts_base(checker: &Checker<'_>, ty: &Type) -> bool {
    match ty {
        Type::Union(items) => items.iter().all(|item| accepts_base(checker, item)),
        _ => checker.foreign_instance(ty) || checker.assignable(&Type::Int, ty),
    }
}
