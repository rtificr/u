//! Outlines and hierarchies use containment and actual call expressions.
//! A declaration signature is never counted as a call.

use crate::{
    analysis::SymbolKind as Kind,
    document::Document,
    resolve::Id,
    server::{Server, is_virtual},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

impl Server {
    fn outline_kind(&self, uri: &str, doc: &Document, id: usize) -> Kind {
        let index = doc.index();
        if index.flow.python_classes.contains_key(&id)
            && self.python_class(&Id(uri.to_owned(), id)).is_some()
        {
            Kind::Class
        } else {
            index.symbols[id].kind
        }
    }

    pub fn document_symbols(&self, uri: &str, doc: &Document) -> Value {
        let symbols = &doc.index().symbols;
        let mut children = HashMap::<usize, Vec<Value>>::new();
        let mut roots = Vec::new();
        // Parents precede children in the index. Build bottom-up without a
        // nested scan (a common hotspot on files with many declarations).
        for (id, s) in symbols.iter().enumerate().rev() {
            if matches!(s.kind, Kind::Parameter | Kind::TypeParameter)
                || s.kind == Kind::Field && !self.active_field(uri, doc.index(), id)
            {
                continue;
            }
            let mut nested = children.remove(&id).unwrap_or_default();
            nested.reverse();
            let item = json!({
                "name":s.name,"detail":s.signature,"kind":self.outline_kind(uri,doc,id).lsp_kind(),
                "range":doc.range(s.range.clone()),"selectionRange":doc.range(s.selection.clone()),
                "children":nested
            });
            if let Some(parent) = s.parent {
                children.entry(parent).or_default().push(item);
            } else {
                roots.push(item);
            }
        }
        roots.reverse();
        Value::Array(roots)
    }

    pub fn workspace_symbols(&self, p: &Value) -> Value {
        let query = p["query"].as_str().unwrap_or_default().to_ascii_lowercase();
        let mut results = Vec::new();
        for (uri, doc) in &self.documents {
            if self.cancelled() {
                return Value::Null;
            }
            if is_virtual(uri) {
                continue;
            }
            let index = doc.index();
            for (id, symbol) in index.symbols.iter().enumerate() {
                if matches!(symbol.kind, Kind::Parameter | Kind::TypeParameter)
                    || symbol.parent.is_none()
                        && symbol.owner.is_none()
                        && symbol.scope.end <= doc.text.len()
                    || symbol
                        .parent
                        .is_some_and(|id| index.symbols[id].kind.is_function())
                    || !symbol.name.to_ascii_lowercase().contains(&query)
                {
                    continue;
                }
                let mut item = json!({"name":symbol.name,"kind":self.outline_kind(uri,doc,id).lsp_kind(),
                    "location":{"uri":uri,"range":doc.range(symbol.selection.clone())}});
                if let Some(owner) = symbol
                    .owner
                    .as_ref()
                    .or_else(|| symbol.parent.map(|p| &index.symbols[p].name))
                {
                    item["containerName"] = json!(owner);
                }
                results.push(item);
            }
        }
        Value::Array(results)
    }

    fn hierarchy_item(&self, id: &Id) -> Value {
        let s = self.symbol(id);
        let doc = &self.documents[&id.0];
        json!({
            "name":s.name,"kind":self.outline_kind(&id.0,doc,id.1).lsp_kind(),"uri":id.0,
            "range":doc.range(s.range.clone()),"selectionRange":doc.range(s.selection.clone()),
            "detail":s.signature,"data":self.data(id)
        })
    }

    pub fn prepare_hierarchy(&self, uri: &str, offset: usize, method: &str) -> Value {
        let Some(token) = self.documents[uri].index().identifier(offset) else {
            return Value::Null;
        };
        let item = if method == "textDocument/prepareTypeHierarchy" {
            self.type_at(uri, token)
                .filter(|ty| self.symbol(ty).kind.is_type() || self.python_class(ty).is_some())
        } else {
            self.callable_at(uri, token)
        };
        item.map_or(Value::Null, |id| json!([self.hierarchy_item(&id)]))
    }

    pub fn type_hierarchy(&self, method: &str, item: &Value) -> Value {
        let Some(id) = self.symbol_from_data(&item["data"]) else {
            return Value::Null;
        };
        let related = if method == "typeHierarchy/supertypes" {
            self.parents(&id)
        } else {
            self.children(&id)
        };
        Value::Array(related.iter().map(|id| self.hierarchy_item(id)).collect())
    }

    pub fn call_hierarchy(&self, method: &str, item: &Value) -> Value {
        let Some(id) = self.symbol_from_data(&item["data"]) else {
            return Value::Null;
        };
        let incoming = method == "callHierarchy/incomingCalls";
        let mut calls = BTreeMap::<Id, Vec<Value>>::new();
        for (uri, doc) in &self.documents {
            if self.cancelled() {
                return Value::Null;
            }
            if !incoming && uri != &id.0 || is_virtual(uri) && uri != &id.0 {
                continue;
            }
            let index = doc.index();
            for call in &index.calls {
                let Some(parent) = call.parent else { continue };
                if !index.symbols[parent].kind.is_function() || (!incoming && parent != id.1) {
                    continue;
                }
                let Some(callee) = self.callable_at(uri, call.callee) else {
                    continue;
                };
                if incoming && callee != id {
                    continue;
                }
                let related = if incoming {
                    Id(uri.clone(), parent)
                } else {
                    callee
                };
                calls
                    .entry(related)
                    .or_default()
                    .push(doc.range(index.tokens[call.callee].span.clone()));
            }
        }
        Value::Array(
            calls
                .into_iter()
                .map(|(target, ranges)| {
                    let key = if incoming { "from" } else { "to" };
                    json!({(key):self.hierarchy_item(&target),"fromRanges":ranges})
                })
                .collect(),
        )
    }
}
