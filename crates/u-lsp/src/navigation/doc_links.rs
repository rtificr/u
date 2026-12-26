//! Explicit documentation names use the same symbol IDs as source
//! navigation, without adding comment text to references or rename edits.
use super::*;
use crate::analysis::is_label;
use u_syntax::Span;

const PYTHON: &str = "u://stdlib/python/python.ui";

pub(crate) enum DocTarget {
    Symbol(Id),
    Module(&'static str, Span),
}

impl Server {
    /// Never use a comment as a URI, or pick the first duplicate declaration
    /// while the user is editing a file that does not yet compile.
    fn doc_symbol(&self, id: Id) -> Option<Id> {
        let id = self.target(id);
        if id.0.starts_with("u://stdlib/") {
            return Some(id);
        }
        file_uri_to_path(&id.0)?;
        let index = self.documents.get(&id.0)?.index();
        let symbol = &index.symbols[id.1];
        let duplicate = index.named(&symbol.name).any(|n| {
            let other = &index.symbols[n];
            n != id.1
                && other.parent == symbol.parent
                && other.owner == symbol.owner
                && (other.top_level() || other.scope == symbol.scope)
        });
        (!duplicate).then_some(id)
    }

    fn doc_target(&self, uri: &str, doc: &Document, span: Span) -> Option<DocTarget> {
        let raw = doc.text.get(span.clone())?;
        let bare = raw.strip_suffix("()").unwrap_or(raw);
        let name = bare.replace("::", ".");
        let mut parts = name.split('.').peekable();
        let head = parts.next()?;
        if !is_label(head) {
            return None;
        }
        let index = doc.index();
        let bundled = uri.starts_with("u://stdlib/");
        // Within a type, an unqualified sibling precedes a module item of
        // the same name, matching the documentation catalog's scope search.
        let mut id = if !bundled
            && parts.peek().is_none()
            && let Some(owner) = index.enclosing(span.start)
            && index.symbols[owner].kind.is_type()
            && let Some(member) = self.member(&Id(uri.to_owned(), owner), head)
        {
            member
        } else if raw == "python" {
            // The bridge can be documented without importing it. Respect a
            // local binding, but follow a real bridge import to its header.
            if let Some(id) = self.by_name(uri, head, span.start)
                && self.module_of(&id).as_deref() != Some(PYTHON)
            {
                id
            } else {
                let selection = self.documents.get(PYTHON)?.index().module_span.clone()?;
                return Some(DocTarget::Module(PYTHON, selection));
            }
        } else if !bundled && let Some(n) = index.local(head, span.start) {
            Id(uri.to_owned(), n)
        } else if matches!(head, "python" | "prelude") && parts.peek().is_some() {
            let module = if head == "python" {
                PYTHON
            } else {
                "u://stdlib/core/prelude.u"
            };
            self.export(module, parts.next()?)?
        } else if (parts.peek().is_some() || bare == raw)
            && let Some(class) = self.builtin_type(head)
        {
            // A primitive class and its conversion function share a name.
            // Match the documentation catalog's str, str() and prelude.str.
            class
        } else if bundled {
            self.builtin(head)?
        } else {
            self.by_name(uri, head, span.start)?
        };
        id = self.doc_symbol(id)?;
        for member in parts {
            let kind = self.symbol(&id).kind;
            if !(kind.is_type() || kind == Kind::Module) || !is_label(member) {
                return None;
            }
            id = self.doc_symbol(self.member(&id, member)?)?;
        }
        Some(DocTarget::Symbol(id))
    }

    pub(crate) fn doc_link_at(&self, uri: &str, offset: usize) -> Option<(Span, DocTarget)> {
        let doc = self.documents.get(uri)?;
        let (&start, &end) = doc.index().doc_links.range(..=offset).next_back()?;
        if offset >= end {
            return None;
        }
        Some((start..end, self.doc_target(uri, doc, start..end)?))
    }

    pub(crate) fn append_doc_links(&self, uri: &str, doc: &Document, links: &mut Vec<Value>) {
        for (&start, &end) in &doc.index().doc_links {
            if self.cancelled() {
                break;
            }
            if let Some(target) = self.doc_target(uri, doc, start..end) {
                let (source, offset) = match &target {
                    DocTarget::Symbol(id) => (id.0.as_str(), self.symbol(id).selection.start),
                    DocTarget::Module(uri, span) => (*uri, span.start),
                };
                let (line, column) = self.documents[source].coordinates(offset);
                let target = format!("{source}#L{},{}", line + 1, column + 1);
                links.push(json!({"range":doc.range(start..end),"target":target}));
            }
        }
    }
}
