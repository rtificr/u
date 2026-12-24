//! TypedDict keys are literal strings. Resolve only a subscript or lookup
//! on a known instance. Keep quoted strings elsewhere free of suggestions.
use super::*;
use crate::{
    python_inspect::RecordKey,
    resolve::{RecordView, string_literal},
};

struct KeyAt<'a> {
    span: Span,
    view: RecordView<'a>,
    name: String,
    key: &'a RecordKey,
}

fn description(view: &RecordView<'_>, name: &str, key: &RecordKey) -> String {
    let mut label = format!("{name:?}: {}", view.type_label(key));
    if !key.qualifiers().is_empty() {
        label.push_str(&format!(" ({})", key.qualifiers()));
    }
    label
}

fn escape(name: &str, quote: char) -> String {
    let mut result = String::new();
    for c in name.chars() {
        match c {
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            '\0' => result.push_str("\\0"),
            _ => {
                if c == quote || c == '\\' {
                    result.push('\\');
                }
                result.push(c);
            }
        }
    }
    result
}

impl Server {
    fn key_at(&self, uri: &str, offset: usize) -> Option<KeyAt<'_>> {
        let index = self.documents.get(uri)?.index();
        let i = index.first(offset);
        let token = index.tokens.get(i)?;
        if !token.span.contains(&offset) || token.text.len() > 2048 {
            return None;
        }
        let name = if index.named_args.contains_key(&i) {
            token.text.clone()
        } else if token.kind == TokenKind::String {
            string_literal(&token.text)?
        } else {
            return None;
        };
        let view = self.record_view(uri, i)?;
        let key = view.fields.get(&name)?;
        Some(KeyAt {
            span: token.span.clone(),
            view,
            name,
            key,
        })
    }

    pub(super) fn record_hover(&self, uri: &str, offset: usize) -> Option<Value> {
        let at = self.key_at(uri, offset)?;
        let label = description(&at.view, &at.name, at.key);
        let owner = &self.symbol(&at.view.owner).name;
        Some(json!({
            "contents":{"kind":"plaintext","value":format!("{owner} key {label}")},
            "range":self.documents[uri].range(at.span)
        }))
    }

    pub(crate) fn navigate_record_key(
        &self,
        uri: &str,
        offset: usize,
        method: &str,
    ) -> Option<Value> {
        let at = self.key_at(uri, offset)?;
        let location = match method {
            "textDocument/typeDefinition" => self.location(&at.view.type_target(at.key)?),
            "textDocument/definition" | "textDocument/declaration" => {
                if let Some((path, line)) = &at.key.source {
                    let pos = json!({"line":line,"character":0});
                    json!({"uri":self.display_uri(path),"range":{"start":pos,"end":pos}})
                } else {
                    let doc = &self.documents[&at.view.owner.0];
                    json!({"uri":at.view.owner.0,"range":doc.range(at.key.selection.clone())})
                }
            }
            _ => return None,
        };
        Some(json!([location]))
    }

    pub(super) fn record_completions(&self, uri: &str, i: usize, offset: usize) -> Option<Value> {
        let doc = self.documents.get(uri)?;
        let token = doc.index().tokens.get(i)?;
        if token.text.len() > 2048 || token.text.contains(['\n', '\r']) {
            return None;
        }
        let view = self.record_view(uri, i)?;
        let raw = token.text.starts_with(['r', 'R']);
        let literal = &token.text[usize::from(raw)..];
        let quote = literal.chars().next()?;
        if !matches!(quote, '\'' | '"') || literal.starts_with(&quote.to_string().repeat(3)) {
            return None;
        }
        let closed = string_literal(&token.text).is_some();
        let start = token.span.start + usize::from(raw) + 1;
        let end = token.span.end - usize::from(closed);
        // Never replace another token swallowed by an unterminated string.
        if !(start..=end).contains(&offset) || !closed && end != offset {
            return None;
        }
        let prefix = string_literal(&format!(
            "{}{quote}",
            doc.text.get(token.span.start..offset)?
        ))?;
        let range = doc.range(start..end);
        let mut items = Vec::new();
        for (name, key) in view.fields {
            if !name.starts_with(&prefix) || name.chars().any(char::is_control) {
                continue;
            }
            let mut text = if raw {
                // Confirm the replacement is representable in this raw string.
                if string_literal(&format!("r{quote}{name}{quote}")).as_ref() != Some(name) {
                    continue;
                }
                name.clone()
            } else {
                escape(name, quote)
            };
            if !closed {
                text.push(quote);
            }
            let detail = description(&view, name, key);
            let label = if name.is_empty() { "\"\"" } else { name };
            items.push(json!({
                "label":label,"kind":10,"detail":detail,
                "textEdit":{"range":range,"newText":text}
            }));
        }
        Some(json!({"isIncomplete":self.inspections.busy(uri),"items":items}))
    }
}
