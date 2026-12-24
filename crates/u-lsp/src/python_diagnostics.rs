//! Check explicit calling conventions and read-only fields from trusted metadata.
//! Python annotations and docstring hints are useful for navigation, but
//! neither is an enforced runtime contract. No imports happen on this path.
use crate::{
    analysis::is_label,
    document::Document,
    index::{Call, Parameter, Supplied},
    server::Server,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use u_syntax::{ParameterKind::*, Span};

impl Server {
    pub fn python_call_diagnostics(&self, uri: &str) -> Vec<Value> {
        let doc = &self.documents[uri];
        if !self.python_diagnostics || !doc.index().complete || doc.index().is_interface {
            return vec![];
        }
        let index = doc.index();
        let mut fields = index
            .writes
            .iter()
            .filter(|i| index.receivers.contains_key(i))
            .copied()
            .collect::<Vec<_>>();
        fields.sort_unstable();
        index
            .calls
            .iter()
            .filter_map(|call| {
                let id = self.callable_at(uri, call.callee)?;
                let definition = self.documents.get(&id.0)?.foreign.get(&id.1)?;
                let sym = self.symbol(&id);
                if !definition.signature_known
                    || !definition.overloads.is_empty()
                    || sym.params.len() != definition.optional.len()
                {
                    return None;
                }
                let supplied = index.flow.supplied(call);
                if !supplied.complete {
                    return None;
                }
                let mut arguments = supplied.slots.as_slice();
                if definition.instance_method
                    && (sym.name != "__call__" || index.token(call.callee) == "__call__")
                {
                    // An alias may hold either a bound or unbound method.
                    let dot = call.callee.checked_sub(1)?;
                    if index.token(dot) != "." {
                        return None;
                    }
                    if self.class_receiver(uri, dot) {
                        // Inspected method signatures already omit the receiver.
                        // An unbound method takes it as an explicit first argument.
                        let Some((first, rest)) = arguments.split_first() else {
                            return Some(warning(
                                doc,
                                &index.tokens[call.callee].span,
                                "missing-argument",
                                format!(
                                    "Unbound Python method `{}` requires an instance",
                                    sym.name
                                ),
                                None,
                            ));
                        };
                        // The inspector need not know the name of a custom receiver.
                        if first.name.is_some() {
                            return None;
                        }
                        arguments = rest;
                    }
                }
                check_call(
                    doc,
                    call,
                    arguments,
                    &sym.name,
                    &sym.params,
                    &definition.optional,
                )
            })
            .chain(fields.into_iter().filter_map(|i| {
                let class = self.inspected_instance(uri, index.receivers.get(&i)?)?;
                let field = self.member(&class, index.token(i))?;
                let metadata = self.documents.get(&field.0)?.foreign.get(&field.1)?;
                metadata.readonly.then(|| {
                    warning(
                        doc,
                        &index.tokens[i].span,
                        "readonly-field",
                        format!(
                            "Python field `{}.{}` is read-only on instances",
                            self.symbol(&class).name,
                            index.token(i)
                        ),
                        None,
                    )
                })
            }))
            .take(100)
            .collect()
    }

    pub fn python_call_actions(&self, uri: &str, doc: &Document, region: &Span) -> Vec<Value> {
        // Read only the server's own published snapshot, never client-supplied
        // diagnostic data. Recheck the syntax before returning a replacement.
        let mut actions = Vec::new();
        for problem in &doc.diagnostics {
            if problem["source"] != "u-python" || !self.python_diagnostics {
                continue;
            }
            let Some(range) = doc.checked_range(&problem["range"]) else {
                continue;
            };
            if range.end < region.start || range.start > region.end {
                continue;
            }
            let fix = &problem["data"];
            let edit = &fix["edit"];
            let (Some(span), Some(replacement)) =
                (doc.checked_range(&edit["range"]), edit["newText"].as_str())
            else {
                continue;
            };
            let mut candidate = doc.text.clone();
            candidate.replace_range(span, replacement);
            if u_syntax::parse(uri, &candidate).is_err() {
                continue;
            }
            let workspace_edit = if self.versioned_edits {
                json!({"documentChanges":[{"textDocument":{"uri":uri,"version":doc.version},"edits":[edit]}]})
            } else {
                json!({"changes":{(uri):[edit]}})
            };
            actions.push(json!({"title":fix["title"],"kind":"quickfix","diagnostics":[problem],"edit":workspace_edit}));
        }
        actions
    }
}

fn warning(doc: &Document, span: &Span, code: &str, message: String, fix: Option<Value>) -> Value {
    let mut result = json!({
        "source":"u-python", "severity":2, "code":format!("python.{code}"),
        "range":doc.range(span.clone()), "message":message
    });
    if let Some(data) = fix {
        result["data"] = data;
    }
    result
}

fn fix(doc: &Document, title: String, span: Span, replacement: &str) -> Value {
    json!({"title":title,"edit":{"range":doc.range(span),"newText":replacement}})
}

/// Match Python's fixed, variadic and keyword rules. Report the first mismatch
/// in a call so one typo doesn't cause a cascade of missing-argument warnings.
fn check_call(
    doc: &Document,
    call: &Call,
    args: &[Supplied<'_>],
    name: &str,
    params: &[Parameter],
    optional: &[bool],
) -> Option<Value> {
    let index = doc.index();
    // The compiler already diagnoses repeated labels and positional arguments
    // after named ones, including in fully dynamic calls.
    let mut labels = HashSet::new();
    let mut positional = 0;
    for arg in args {
        match arg.name {
            Some(key) if !labels.insert(key) => return None,
            None if !labels.is_empty() => return None,
            None => positional += 1,
            _ => {}
        }
    }
    let capacity = params
        .iter()
        .take_while(|p| matches!(p.kind, PositionalOnly | PositionalOrNamed))
        .count();
    if positional > capacity && !params.iter().any(|p| p.kind == VarPositional) {
        let extra = args[capacity].span;
        let mut available = params
            .iter()
            .filter(|p| p.kind == KeywordOnly && !labels.contains(p.name.as_str()));
        if args[capacity].direct
            && positional == capacity + 1
            && let Some(p) = available.next()
            && available.next().is_none()
            && is_label(&p.name)
        {
            let prefix = format!("{}: ", p.name);
            let edit = fix(
                doc,
                format!("Pass `{}` by name", p.name),
                extra.start..extra.start,
                &prefix,
            );
            return Some(warning(
                doc,
                extra,
                "keyword-only",
                format!(
                    "Python `{name}` accepts at most {capacity} positional arguments. `{}` is keyword-only",
                    p.name
                ),
                Some(edit),
            ));
        }
        return Some(warning(
            doc,
            extra,
            "extra-positional",
            format!(
                "Python `{name}` accepts at most {capacity} positional arguments, got {positional}"
            ),
            None,
        ));
    }

    let fixed = positional.min(capacity);
    let kwargs = params.iter().any(|p| p.kind == VarKeyword);
    for (n, arg) in args.iter().enumerate().skip(positional) {
        let key = arg.name?;
        let i = index.first(arg.span.start);
        let span = if arg.direct {
            &index.tokens.get(i)?.span
        } else {
            arg.span
        };
        let slot = params.iter().position(|p| p.name == key);
        if let Some(j) = slot.filter(|&j| params[j].accepts_name()) {
            if j < fixed {
                return Some(warning(
                    doc,
                    span,
                    "duplicate-argument",
                    format!("Python `{name}` already received `{key}` positionally"),
                    None,
                ));
            }
        } else if kwargs {
            // Positional-only names are legal **kwargs keys, but they do not
            // supply the corresponding positional argument.
            continue;
        } else if let Some(j) = slot.filter(|&j| params[j].kind == PositionalOnly) {
            // Removing a label is safe only at the matching positional slot.
            let edit =
                (arg.direct && n == positional && n == j && index.token(i + 1) == ":").then(|| {
                    let end = index.tokens[i + 1].span.end;
                    let rest = &doc.text[end..arg.span.end];
                    let end = arg.span.end - rest.trim_start_matches([' ', '\t']).len();
                    fix(
                        doc,
                        format!("Pass `{key}` positionally"),
                        span.start..end,
                        "",
                    )
                });
            return Some(warning(
                doc,
                span,
                "positional-only",
                format!("Python `{name}` requires `{key}` as a positional-only argument"),
                edit,
            ));
        } else {
            let mut similar = params.iter().skip(fixed).filter(|p| {
                p.accepts_name()
                    && !labels.contains(p.name.as_str())
                    && typo(key, &p.name)
                    && is_label(&p.name)
            });
            let mut message = format!("Unknown keyword `{key}` for Python `{name}`");
            let edit = similar
                .next()
                .filter(|_| arg.direct && similar.next().is_none())
                .map(|p| {
                    message.push_str(&format!(". Did you mean `{}`?", p.name));
                    fix(
                        doc,
                        format!("Change `{key}` to `{}`", p.name),
                        span.clone(),
                        &p.name,
                    )
                });
            return Some(warning(doc, span, "unknown-keyword", message, edit));
        }
    }
    for (i, p) in params.iter().enumerate() {
        if optional[i]
            || matches!(p.kind, VarPositional | VarKeyword)
            || i < fixed
            || (p.accepts_name() && labels.contains(p.name.as_str()))
        {
            continue;
        }
        let mode = match p.kind {
            KeywordOnly => "keyword-only ",
            PositionalOnly => "positional-only ",
            _ => "",
        };
        return Some(warning(
            doc,
            &index.tokens[call.callee].span,
            "missing-argument",
            format!(
                "Python `{name}` is missing required {mode}argument `{}`",
                p.name
            ),
            None,
        ));
    }
    None
}

// A single insertion, deletion, substitution or adjacent transposition. U
// identifiers are ASCII. Keep both time and memory linear in label length.
fn typo(a: &str, b: &str) -> bool {
    if a.len().abs_diff(b.len()) > 1 || a.len().max(b.len()) < 3 || !b.is_ascii() {
        return false;
    }
    let (a, b) = if a.len() <= b.len() {
        (a.as_bytes(), b.as_bytes())
    } else {
        (b.as_bytes(), a.as_bytes())
    };
    let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    if a.len() != b.len() {
        return a[i..] == b[i + 1..];
    }
    i < a.len()
        && (a[i + 1..] == b[i + 1..]
            || (i + 1 < a.len()
                && a[i] == b[i + 1]
                && a[i + 1] == b[i]
                && a[i + 2..] == b[i + 2..]))
}
