//! Static binding for fixed-width scalar calls. Instructions still produce
//! the operands in source order. Each formal reads its own operand and keeps
//! that operand's original span for diagnostics. A miss declines lowering.
use super::*;
use u_syntax::ParameterKind;

pub(super) struct BoundArg<'a> {
    pub(super) input: usize,
    pub(super) span: &'a Span,
}

#[derive(Clone, Copy)]
pub(super) enum Signature<'a> {
    Declaration(&'a [Param]),
    Closure(&'a Function),
}

pub(super) fn fixed(kind: ParameterKind) -> bool {
    matches!(
        kind,
        ParameterKind::PositionalOnly
            | ParameterKind::PositionalOrNamed
            | ParameterKind::KeywordOnly
    )
}

impl Signature<'_> {
    pub(super) fn bind(self, args: &[CallArg]) -> Option<Box<[BoundArg<'_>]>> {
        let mut order = Vec::with_capacity(args.len());
        self.each_slot(args, |_, source| {
            order.push(source?);
            Some(())
        })?;
        Some(order.into_boxed_slice())
    }

    /// Map formal slots to source positions, leaving a missing input for
    /// the caller to validate against its own default-expression policy.
    pub(super) fn each_slot<'a>(
        self,
        args: &'a [CallArg],
        mut visit: impl FnMut(usize, Option<BoundArg<'a>>) -> Option<()>,
    ) -> Option<()> {
        let count = match self {
            Self::Declaration(params) => params.len(),
            Self::Closure(fun) => fun.params.len(),
        };
        if args.len() > count {
            return None;
        }
        let mut named = HashMap::new();
        for (index, arg) in args.iter().enumerate() {
            if arg.spread.is_some() {
                return None;
            }
            if let Some(label) = &arg.name {
                if named.insert(label.as_str(), index).is_some() {
                    return None;
                }
            } else if !named.is_empty() {
                return None;
            }
        }
        let positional = args.len() - named.len();
        for i in 0..count {
            let (name, kind) = match self {
                Self::Declaration(p) => (&p[i].name, p[i].kind),
                Self::Closure(fun) => (&fun.params[i].0, fun.specs.get(i)?.kind),
            };
            let input = match (kind, i < positional) {
                (ParameterKind::PositionalOnly | ParameterKind::PositionalOrNamed, true) => Some(i),
                (ParameterKind::PositionalOnly, false) => None,
                (ParameterKind::PositionalOrNamed | ParameterKind::KeywordOnly, false)
                    if !name.is_empty() =>
                {
                    named.remove(name.as_str())
                }
                _ => return None,
            };
            visit(
                i,
                input.map(|input| BoundArg {
                    input,
                    span: &args[input].value.span,
                }),
            )?;
        }
        named.is_empty().then_some(())
    }
}
