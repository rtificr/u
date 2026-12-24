//! Literal input selection for the standard Python function adapter.
//! A selection is a view of a U callable. Keep its original receiver and
//! evaluate defaults through that declaration only when the adapter is called.
use super::*;

// The bridge generates an actual Python function and rejects reserved names
// even when a parameter is positional-only or fixed by the adapter.
fn python_parameter(name: &str) -> bool {
    const RESERVED: &[&str] = &[
        "False",
        "None",
        "True",
        "__debug__",
        "and",
        "as",
        "assert",
        "async",
        "await",
        "break",
        "class",
        "continue",
        "def",
        "del",
        "elif",
        "else",
        "except",
        "finally",
        "for",
        "from",
        "global",
        "if",
        "import",
        "in",
        "is",
        "lambda",
        "nonlocal",
        "not",
        "or",
        "pass",
        "raise",
        "return",
        "try",
        "while",
        "with",
        "yield",
    ];
    !RESERVED.contains(&name)
}

#[derive(Clone, Debug)]
pub(super) struct Adapter {
    pub(super) target: Ty,
    pub(super) params: Vec<Parameter>,
    declared: Vec<usize>,
    fixed: Vec<(usize, Option<Ty>)>,
}

impl Adapter {
    /// Translate visible slots back into the original signature. Omitting
    /// defaults can leave gaps, so forward all nameable parameters by name.
    /// Track a callback argument through this translation while editing.
    pub(super) fn forward(
        &self,
        server: &Server,
        args: &[(Option<String>, Option<Ty>)],
        callback: Option<usize>,
    ) -> Option<(Arguments, usize)> {
        if args.len() > self.params.len() || callback.is_none() && args.len() != self.params.len() {
            return None;
        }
        let all = &server.symbol(self.target.callable.as_ref()?).params;
        let mut values = vec![None; all.len()];
        for (i, fixed) in &self.fixed {
            values[*i] = Some((fixed.clone(), false));
        }
        for (i, (name, value)) in args.iter().enumerate() {
            let slot = slot(&self.params, i, name.as_deref())?;
            let at = self.declared[slot];
            if values[at]
                .replace((value.clone(), callback == Some(i)))
                .is_some()
            {
                return None;
            }
        }
        let mut forwarded = Vec::new();
        let mut position = 0;
        for (param, entry) in all.iter().zip(values) {
            let Some((value, tracking)) = entry else {
                continue;
            };
            if tracking {
                position = forwarded.len();
            }
            let label = param.accepts_name().then(|| param.name.clone());
            forwarded.push((label, value));
        }
        Some((forwarded, position))
    }
}

impl Query<'_> {
    pub(super) fn projected_callback(&mut self, uri: &str, args: &[Argument]) -> Option<Ty> {
        let [Argument::Single((None, target)), options @ ..] = args else {
            return None;
        };
        if !(1..=2).contains(&options.len()) {
            return None;
        }
        let server = self.server;
        let doc = server.documents.get(uri)?;
        let flow = &doc.index().flow;
        let literal = |span: &Span| {
            let text = doc.text.get(span.clone())?;
            (text.len() <= 512).then(|| string_literal(text))?
        };
        let mut inputs = None;
        let mut bound = None;
        let mut previous = None;
        for arg in options {
            let Argument::Single((Some(label), span)) = arg else {
                return None;
            };
            if previous.replace(label) == Some(label) {
                return None;
            }
            // Comprehensions share a flow step with literal collections but
            // their width and contents depend on run-time input.
            if flow.comprehensions.contains(span) {
                return None;
            }
            match (label.as_str(), flow.steps.get(span)?) {
                // Empty U parentheses pass None. An empty list explicitly
                // requests a callable with zero visible parameters.
                ("inputs" | "bind", Step::Tuple(items)) if items.is_empty() => (),
                ("inputs", Step::Array(items) | Step::Tuple(items))
                    if inputs.is_none() && items.len() <= 64 =>
                {
                    inputs = Some(items.iter().map(literal).collect::<Option<Vec<_>>>()?);
                }
                ("bind", Step::Dict(keys, values)) if bound.is_none() && keys.len() <= 64 => {
                    let mut bindings = HashMap::new();
                    for (k, v) in keys.iter().zip(values) {
                        if bindings.insert(literal(k)?, v).is_some() {
                            return None;
                        }
                    }
                    bound = Some(bindings);
                }
                _ => return None,
            }
        }
        let target = self.expr(uri, target)?;
        let Some(inputs) = inputs else {
            return (bound.is_none()
                && (target.name == "fn" || self.callable_id(&target).is_some()))
            .then_some(target);
        };
        let mut bound = bound.unwrap_or_default();
        let id = target.callable.as_ref()?;
        let decl = &server.documents[&id.0];
        let symbol = server.symbol(id);
        // Only a concrete U signature establishes the parameter order.
        // Implicit enum receivers, host methods and already adapted callables
        // may have a different externally visible calling convention.
        if target.adapter.is_some()
            || decl.index().is_interface
            || decl.index().linked.contains(&id.1)
            || symbol.params.len() > 64
            || !(symbol.kind.is_function() || target.closure.is_some())
            || symbol.kind == Kind::Method && target.receiver.as_ref().is_none_or(|v| v.is_class())
            || symbol
                .parent
                .is_some_and(|parent| decl.index().symbols[parent].kind == Kind::Enum)
            || target
                .receiver
                .as_ref()
                .and_then(|v| v.symbol.as_ref())
                .is_some_and(|owner| server.binds_receiver(owner, id))
        {
            return None;
        }
        let mut params = vec![];
        let mut declared = vec![];
        let mut fixed = vec![];
        let mut skipped = false;
        for (i, p) in symbol.params.iter().enumerate() {
            if !python_parameter(&p.name)
                || matches!(
                    p.kind,
                    ParameterKind::VarPositional | ParameterKind::VarKeyword
                )
            {
                return None;
            }
            let default = p.label.split_once(" = ");
            if inputs.get(params.len()) == Some(&p.name) {
                let mut visible = p.clone();
                if let Some((required, _)) = default {
                    visible.label = required.to_owned();
                }
                params.push(visible);
                declared.push(i);
            } else if let Some(span) = bound.remove(&p.name) {
                fixed.push((i, self.expr(uri, span)));
            } else if default.is_some() {
                skipped = true;
                continue;
            } else {
                return None;
            }
            if skipped && p.kind == ParameterKind::PositionalOnly {
                return None;
            }
        }
        if params.len() != inputs.len() || !bound.is_empty() {
            return None;
        }
        let head = symbol.signature.split_once('(')?.0;
        let mut label = format!("{head}({})", Parameter::list(&params));
        if symbol.kind.is_function()
            && let Some(ty) = &symbol.ty
        {
            label.push_str(&format!(" -> {ty}"));
        }
        let mut value = Value::new(&label, None, vec![]);
        let v = Rc::get_mut(&mut value)?;
        v.callable = Some(id.clone());
        v.receiver = target.receiver.clone();
        v.adapter = Some(Rc::new(Adapter {
            target,
            params,
            declared,
            fixed,
        }));
        Some(value)
    }
}
