//! Text edits are derived from shared formatter output or one verified parser
//! diagnostic. No raw delimiter counts, and no whole-file replacements for
//! range or on-type formatting.

use crate::{analysis::TokenKind, document::Document, server::Server};
use serde_json::{Value, json};
use u_syntax::Span;

fn whitespace_changes<'a>(line: &str, formatted: &'a str) -> Vec<(Span, &'a str)> {
    if line == formatted {
        return vec![];
    }
    // Align all non-trivia characters. The shared formatter already checks
    // token equality, but reject a changed line shape rather than risk a
    // cross-line edit. UTF-8 char_indices keeps every range on a boundary.
    let keep = |(_, ch): &(usize, char)| !matches!(ch, ' ' | '\t' | '\x0c' | '\r');
    let mut old = line.char_indices().filter(keep);
    let mut new = formatted.char_indices().filter(keep);
    let (mut left, mut right) = (0, 0);
    let mut result = Vec::new();
    loop {
        let (end, next, width) = match (old.next(), new.next()) {
            (Some((a, x)), Some((b, y))) if x == y => (a, b, x.len_utf8()),
            (None, None) => (line.len(), formatted.len(), 0),
            _ => return vec![],
        };
        if line[left..end] != formatted[right..next] {
            result.push((left..end, &formatted[right..next]));
        }
        if width == 0 {
            return result;
        }
        left = end + width;
        right = next + width;
    }
}

impl Server {
    pub fn format(&self, uri: &str, doc: &Document, p: &Value, method: &str) -> Value {
        if !self.writable(uri) {
            return json!([]);
        }
        let full = method == "textDocument/formatting";
        let region = match method {
            "textDocument/onTypeFormatting" => doc
                .checked_offset(&p["position"])
                .map(|i| doc.line_range(doc.line(i))),
            "textDocument/rangeFormatting" => doc.checked_range(&p["range"]),
            _ => Some(0..doc.text.len()),
        };
        let Some(region) = region.filter(|r| !r.is_empty()) else {
            return json!([]);
        };
        let options = &p["options"];
        let tab_size = options["tabSize"].as_u64().unwrap_or(4).clamp(1, 32) as usize;
        let indent = if options["insertSpaces"] == false {
            "\t".into()
        } else {
            " ".repeat(tab_size)
        };
        let Ok(formatted) = u_project::format_source(&doc.text, &indent) else {
            return json!([]);
        };
        let mut edits = Vec::new();
        for (line, after) in formatted.lines().enumerate() {
            let r = doc.line_range(line);
            if r.start >= region.end {
                break;
            }
            if r.end < region.start {
                continue;
            }
            for (relative, replacement) in whitespace_changes(&doc.text[r.clone()], after) {
                let range = r.start + relative.start..r.start + relative.end;
                if range.start >= region.start
                    && range.end <= region.end
                    && range.start < region.end
                {
                    edits.push(json!({"range":doc.range(range),"newText":replacement}));
                }
            }
        }
        if full && !doc.text.ends_with('\n') && options["insertFinalNewline"] != false {
            let end = doc.text.len();
            let newline = if doc.text.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            edits.push(json!({"range":doc.range(end..end),"newText":newline}));
        }
        Value::Array(edits)
    }

    pub fn code_actions(&self, uri: &str, doc: &Document, p: &Value) -> Value {
        let Some(region) = doc.checked_range(&p["range"]) else {
            return json!([]);
        };
        if !self.writable(uri)
            || p["context"]["only"]
                .as_array()
                .is_some_and(|only| !only.iter().any(|s| s == "quickfix"))
        {
            return json!([]);
        }
        let mut actions = self.python_call_actions(uri, doc, &region);
        for problem in &doc.diagnostics {
            let Some(range) = doc.checked_range(&problem["range"]) else {
                continue;
            };
            if range.end < region.start || range.start > region.end {
                continue;
            }
            let message = problem["message"].as_str().unwrap_or_default();
            let mut offset = range.start;
            let (title, insert) = if message == "expected `:` and a type after parameter name" {
                let index = doc.index();
                let Some(i) = index.before(range.start) else {
                    continue;
                };
                let token = &index.tokens[i];
                if token.kind != TokenKind::Ident {
                    continue;
                }
                offset = token.span.end;
                ("Annotate parameter as any", ": any")
            } else if message.starts_with("expected `}`")
                || message.starts_with("expected closing brace")
            {
                (
                    "Insert missing }",
                    if offset == doc.text.len() && !doc.text.ends_with('\n') {
                        "\n}"
                    } else {
                        "}"
                    },
                )
            } else if message.starts_with("expected `)`")
                || message.starts_with("expected closing parenthesis")
            {
                ("Insert missing )", ")")
            } else if message.starts_with("expected `]`") {
                ("Insert missing ]", "]")
            } else {
                continue;
            };
            let mut candidate = doc.text.clone();
            candidate.insert_str(offset, insert);
            let valid = if doc.index().is_interface {
                u_syntax::parse_interface(uri, &candidate).is_ok()
            } else {
                u_syntax::parse(uri, &candidate).is_ok()
            };
            if !valid {
                continue;
            }
            actions.push(
                json!({"title":title,"kind":"quickfix","diagnostics":[problem],
                "edit":{"changes":{(uri):[{"range":doc.range(offset..offset),"newText":insert}]}}}),
            );
        }
        Value::Array(actions)
    }
}
