//! The prelude supplies iterable operations via dot calls. Derive each form
//! from the displayed overload so it keeps the same labels and defaults.
use super::Item;
use serde::Serialize;
use u_syntax::TokenKind;

#[derive(Serialize)]
pub(super) struct ChainSignature {
    pub receiver: String,
    pub signature: String,
}

/// Match dot calls, full paths and a pasted receiver/signature pair. A
/// complete result ending in int outranks the prefix of int | float.
pub(super) fn matching<'a>(forms: &'a [ChainSignature], query: &str) -> Vec<&'a ChainSignature> {
    let mut partial = Vec::new();
    if forms.is_empty() || !query.contains('.') {
        return partial;
    }
    let query = query.trim().to_ascii_lowercase();
    let mut exact = Vec::new();
    for form in forms {
        let target = query
            .strip_prefix(&form.receiver.to_ascii_lowercase())
            .unwrap_or(&query)
            .trim();
        let signature = form.signature.to_ascii_lowercase();
        let line = if target.starts_with('.') {
            &signature[signature.find('.').unwrap_or(0)..]
        } else {
            &signature
        };
        if target == line {
            exact.push(form);
        } else if let Some((path, _)) = line.split_once('(')
            && (target.strip_suffix("()").unwrap_or(target) == path
                || target.starts_with(path) && line.starts_with(target))
        {
            partial.push(form);
        }
    }
    if exact.is_empty() { partial } else { exact }
}

/// Split only at the top level. A callback, a tuple or a generic type can
/// itself take multiple parameters. Literal defaults are single tokens.
fn form(name: &str, declaration: &str) -> Option<ChainSignature> {
    let (_, tail) = declaration.split_once('(')?;
    let (params, result) = tail.rsplit_once(") -> ")?;
    let mut fields = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    for token in u_syntax::lex_recovering(params) {
        match token.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::Less => depth += 1,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::Greater => depth -= 1,
            TokenKind::Comma if depth == 0 => {
                fields.push(params[start..token.span.start].trim());
                start = token.span.end;
            }
            _ => {}
        }
    }
    fields.push(params[start..].trim());

    // map and filter put the callback before the input. In the variadic
    // zip form the receiver occupies one slot in the pack, leaving the rest.
    let position = usize::from(matches!(name, "map" | "filter"));
    let (value, ty) = fields.get(position)?.split_once(": ")?;
    if !ty.starts_with("Iterable<") {
        return None;
    }
    let value = if value.starts_with('*') {
        "items"
    } else {
        fields.remove(position);
        if fields.first() == Some(&"/") {
            fields.remove(0);
        }
        value
    };
    let args = fields.join(", ");
    Some(ChainSignature {
        receiver: format!("{value}: {ty}"),
        signature: format!("{value}.{name}({args}) -> {result}"),
    })
}

pub(super) fn link(items: &mut [Item]) {
    for item in items.iter_mut().filter(|i| i.group == "Prelude") {
        item.chain_signatures = item
            .signatures()
            .filter_map(|s| form(&item.name, s))
            .collect();
    }
    for owner in ["Iterator", "Iterable"] {
        let functions = items
            .iter()
            .filter(|i| !i.chain_signatures.is_empty())
            // A declared member takes precedence over a prelude function.
            .filter(|i| !items.iter().any(|m| m.group == owner && m.name == i.name))
            .map(|i| i.id.clone())
            .collect();
        if let Some(item) = items.iter_mut().find(|i| i.id == owner) {
            item.chained_functions = functions;
        }
    }
}
