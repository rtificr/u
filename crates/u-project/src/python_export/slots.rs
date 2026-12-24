//! Python looks up data-model methods on the type. Only U declarations
//! install descriptors, never instance fields or unbound enum helpers.
use super::*;
use std::sync::LazyLock;

static DESCRIPTORS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    include_str!("../../../../stdlib/python/slots.txt")
        .split_ascii_whitespace()
        .collect()
});

pub(super) fn descriptor(name: &str) -> bool {
    name.starts_with("__") && DESCRIPTORS.contains(name)
}

#[derive(Default)]
struct Layer {
    // None inherits. Some(false) means CPython installed __hash__ = None
    // when the class declared __eq__ without declaring __hash__.
    hash: Option<bool>,
    eq: bool,
    ne: bool,
}

#[derive(Default)]
pub(super) struct SpecialMethods {
    local: Layer,
    // Each entry represents a public base in the emitted hierarchy.
    parents: Vec<Layer>,
}

impl SpecialMethods {
    // Walk from derived to base. A private base is flattened into this
    // declaration while a public base contributes ordinary inheritance.
    pub(super) fn layer<'a>(&mut self, items: impl Iterator<Item = &'a Stmt>, depth: usize) {
        let layer = if depth == 0 {
            &mut self.local
        } else {
            self.parents.resize_with(depth, Layer::default);
            &mut self.parents[depth - 1]
        };
        let (mut hash, mut eq) = (false, false);
        for item in items {
            if let Stmt::Def { name, .. } = item {
                match name.as_str() {
                    "__hash__" => hash = true,
                    "__eq__" => eq = true,
                    "__ne__" => layer.ne = true,
                    _ => {}
                }
            }
        }
        layer.eq |= eq;
        layer.hash = layer.hash.or((hash || eq).then_some(hash));
    }

    pub(super) fn needs_ancestors(&self) -> bool {
        self.local.hash.is_some() || self.local.ne
    }

    pub(super) fn emit_hash(&self, typing: &str, members: &mut Vec<String>) {
        let inherited = self.parents.iter().find_map(|parent| parent.hash);
        if self.local.hash == Some(false) && inherited != Some(false) {
            // Follow typeshed's representation of an unhashable class.
            // This intentionally replaces object.__hash__ with None.
            members.push(format!(
                "__hash__: {typing}.ClassVar[None]  # type: ignore[assignment]"
            ));
        }
    }
}

pub(super) fn needs_alias(name: &str, mut args: impl Iterator<Item = ParameterKind>) -> bool {
    matches!(name, "__delitem__" | "__eq__" | "__ne__")
        || args.any(|kind| {
            matches!(
                kind,
                ParameterKind::PositionalOrNamed
                    | ParameterKind::KeywordOnly
                    | ParameterKind::VarKeyword
            )
        })
}

impl Writer<'_> {
    pub(super) fn interface_descriptor(
        &mut self,
        owner: &str,
        method: &InterfaceMethod,
        scope: &[String],
        params: &[Parameter<'_>],
    ) -> String {
        // Use a private, unbound method. Its class parameters specialize
        // with the protocol instead of asking a checker to infer them
        // recursively from the receiver of this very same protocol.
        let name = &method.name;
        let symbol = self
            .types
            .private(&format!("_u_{owner}_{}", name.trim_matches('_')));
        // Interface declarations may use self as a public argument name.
        // Keep that label and move the implicit receiver out of its way.
        let receiver = if params.iter().any(|p| p.0 == "self") {
            self.types.private("_u_receiver")
        } else {
            "self".to_owned()
        };
        let args = std::iter::once((receiver.as_str(), "any", ParameterSpec::default()))
            .chain(params.iter().copied());
        let signature = self.module_scope(|this| {
            this.callable(
                "invoke",
                args,
                &method.type_params,
                &method.return_type,
                CallKind::Descriptor(name),
                scope,
            )
        });
        let helper = format!("{symbol}{}", generics(scope));
        self.descriptors
            .push(format!("class {helper}:\n    {signature}"));
        // Mypy requires an explicit annotation on a Protocol assignment
        // even for a fully annotated method. The alias preserves the
        // descriptor's argument labels and its input and output types.
        let issues = if matches!(name.as_str(), "__eq__" | "__ne__")
            && !self
                .module_scope(|this| this.accepts_object(params, false, scope, &method.return_type))
        {
            "assignment, misc"
        } else {
            "misc"
        };
        format!("{name} = {helper}.invoke  # type: ignore[{issues}]")
    }

    pub(super) fn descriptor_signature(
        &mut self,
        owner: &str,
        method: &Stmt,
        scope: &[String],
        tag: bool,
        specials: &SpecialMethods,
    ) -> Option<String> {
        let Stmt::Def {
            name,
            params,
            type_params,
            return_type,
            ..
        } = method
        else {
            return None;
        };
        if name == "__hash__" && specials.local.hash == Some(false) {
            // A hidden base supplied a hash which the subclass disabled.
            return None;
        }
        fn parameter(p: &Param) -> Parameter<'_> {
            (p.name.as_str(), p.annotation_or_any(), p.spec())
        }
        let arguments = &params[usize::from(tag)..];
        let alias = needs_alias(name, arguments.iter().map(|p| p.kind));
        let mut declaration = if alias {
            // Special method names cause many type checkers to erase
            // argument labels. A private function alias models descriptor
            // binding without adding a fictitious helper on each instance.
            let symbol = self
                .types
                .private(&format!("_u_{owner}_{}", name.trim_matches('_')));
            let receiver = if scope.is_empty() {
                owner.to_owned()
            } else {
                format!("{owner}<{}>", scope.join(","))
            };
            let args = (!tag)
                .then_some(("self", receiver.as_str(), ParameterSpec::default()))
                .into_iter()
                .chain(params.iter().map(parameter));
            let generics = [scope, type_params].concat();
            let signature = self.module_scope(|this| {
                this.callable(
                    &symbol,
                    args,
                    &generics,
                    return_type,
                    CallKind::Descriptor(name),
                    &[],
                )
            });
            self.descriptors.push(signature);
            format!("{name} = {symbol}")
        } else {
            self.signature(name, params, type_params, return_type, !tag, scope)
        };

        // A U declaration can deliberately narrow object comparison, or
        // restore a disabled hash. Preserve the real input/output contract
        // for callers while marking that one incompatible base override.
        // Method overrides must respect every ancestor. For a function
        // alias, a declaration on the immediate base already specifies
        // the callable type. Otherwise object supplies the contract.
        let restores_hash = name == "__hash__"
            && specials
                .parents
                .iter()
                .any(|parent| parent.hash == Some(false));
        let parent = specials.parents.first();
        let compares = match name.as_str() {
            "__eq__" => !parent.is_some_and(|p| p.eq),
            "__ne__" => !parent.is_some_and(|p| p.ne),
            _ => false,
        };
        if restores_hash
            || (compares
                && !self.module_scope(|this| {
                    this.accepts_object(
                        &params.iter().map(parameter).collect::<Vec<_>>(),
                        tag,
                        scope,
                        return_type,
                    )
                }))
        {
            declaration.push_str(if alias {
                "  # type: ignore[assignment]"
            } else {
                "  # type: ignore[override]"
            });
        }
        Some(declaration)
    }

    fn accepts_object(
        &mut self,
        params: &[Parameter<'_>],
        tag: bool,
        scope: &[String],
        result: &str,
    ) -> bool {
        let dynamic = format!("{}.Any", self.types.typing());
        let output = self.types.annotation(result, scope);
        if output != dynamic && output != format!("{}.bool", self.types.builtins()) {
            return false;
        }
        // A keyword or name-mangled parameter erased the complete input
        // list in callable(). Do not diagnose or import erased operands.
        if params.iter().any(|p| !bindable(p.0)) {
            return true;
        }
        let Some((argument, rest)) = params[usize::from(tag)..].split_first() else {
            return false;
        };
        if matches!(
            argument.2.kind,
            ParameterKind::KeywordOnly | ParameterKind::VarKeyword
        ) || rest.iter().any(|p| {
            !p.2.optional
                && !matches!(
                    p.2.kind,
                    ParameterKind::VarPositional | ParameterKind::VarKeyword
                )
        }) {
            return false;
        }
        let input = self.types.annotation(argument.1, scope);
        input == dynamic || input == format!("{}.object", self.types.builtins())
    }
}
