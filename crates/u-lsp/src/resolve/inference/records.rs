//! Python record projections. Tuple slots and dictionary keys retain the
//! defining module of their annotations, even across selective imports.
use super::*;
use crate::{index::KeyOwner, python_inspect::RecordKey};
use std::collections::BTreeMap;

impl Value {
    pub(super) fn dict_view(&self) -> bool {
        self.symbol.is_none()
            && matches!(
                self.name.as_str(),
                "dict_keys" | "dict_values" | "dict_items"
            )
    }

    /// A slice of a tuple subclass produces a plain tuple. Preserve the
    /// exact slots for literal bounds. Use wider arithmetic for i64::MIN
    /// stride and for a large positive step from a nonzero start.
    pub(super) fn tuple_slice(&self, [start, stop, step]: [Option<i64>; 3]) -> Option<Ty> {
        let step = i128::from(step.unwrap_or(1));
        if step == 0 {
            return None;
        }
        if !self.fixed_tuple() {
            return self.common_item().cloned().map(Value::repeated_tuple);
        }
        let len = self.args.len() as i128;
        let reverse = step < 0;
        let (low, high) = if reverse { (-1, len - 1) } else { (0, len) };
        let adjust = |n: i64| {
            let n = i128::from(n);
            (if n < 0 { n + len } else { n }).clamp(low, high)
        };
        let mut i = start.map_or(if reverse { high } else { low }, adjust);
        let end = stop.map_or(if reverse { low } else { high }, adjust);
        let mut items = Vec::new();
        while if reverse { i > end } else { i < end } {
            items.push(self.args.get(usize::try_from(i).ok()?)?.clone());
            i += step;
        }
        Some(Value::new("tuple", None, items))
    }
}

impl<'a> Query<'a> {
    pub(super) fn typed_keys(&self, recv: &Ty) -> Option<&'a BTreeMap<String, RecordKey>> {
        if recv.is_class() {
            return None;
        }
        self.server.typed_dict(recv.symbol.as_ref()?)
    }

    pub(super) fn literal_key(&self, uri: &str, key: &Span) -> Option<String> {
        let text = self.server.documents.get(uri)?.text.get(key.clone())?;
        if text.len() > 2048 {
            return None;
        }
        string_literal(text)
    }

    pub(super) fn key_type(&self, recv: &Ty, key: &RecordKey) -> Option<Ty> {
        let id = recv.symbol.as_ref()?;
        let mut bindings = self.bindings(recv);
        for parameter in self.generic_names(id) {
            bindings
                .entry(parameter.clone())
                .or_insert_with(|| self.plain("any"));
        }
        self.annotated(id, &key.annotation, &bindings)
    }

    pub(super) fn record_method<'b>(&self, called: &'b Ty) -> Option<(&'a str, &'b Ty)> {
        let recv = called.receiver.as_ref()?;
        self.typed_keys(recv)?;
        Some((&self.server.symbol(called.callable.as_ref()?).name, recv))
    }

    fn lookup_receiver(&self, called: &Ty) -> Option<Ty> {
        let (method, recv) = self.record_method(called)?;
        lookup(method).then(|| recv.clone())
    }

    /// Dict views iterate over keys or values, without positional indexing.
    /// An open TypedDict can include additional values of an unknown type.
    pub(super) fn record_call(
        &mut self,
        uri: &str,
        recv: &Ty,
        method: &str,
        args: &[Argument],
    ) -> Option<Ty> {
        if args.is_empty() {
            let (kind, item) = match method {
                "copy" => return Some(recv.clone()),
                "keys" => ("dict_keys", self.plain("str")),
                "values" => ("dict_values", self.plain("any")),
                "items" => (
                    "dict_items",
                    Value::new("tuple", None, vec![self.plain("str"), self.plain("any")]),
                ),
                _ => return None,
            };
            return Some(Value::new(kind, None, vec![item]));
        }
        // Each supported lookup takes a positional key. A spread or a
        // fallback with a different type cannot establish a single target.
        if !lookup(method) {
            return None;
        }
        let [Argument::Single((None, key)), rest @ ..] = args else {
            return None;
        };
        let name = self.literal_key(uri, key)?;
        let field = self.typed_keys(recv)?.get(&name)?;
        let ty = self.key_type(recv, field)?;
        match rest {
            [] => Some(ty),
            [Argument::Single((None, fallback))] => {
                let other = self.expr(uri, fallback)?;
                (other.name == "()" || Value::same_type(&ty, &other)).then_some(ty)
            }
            _ => None,
        }
    }
}

fn lookup(method: &str) -> bool {
    matches!(method, "get" | "pop" | "setdefault")
}

/// Keep the owner and substitutions local to the request. Keys are never
/// registered as member symbols, candidates for rename, or Python imports.
pub(crate) struct RecordView<'a> {
    pub owner: Id,
    pub fields: &'a BTreeMap<String, RecordKey>,
    query: Query<'a>,
    receiver: Ty,
}

impl RecordView<'_> {
    pub fn type_label(&self, key: &RecordKey) -> String {
        self.query
            .key_type(&self.receiver, key)
            .map(|ty| ty.label())
            .unwrap_or_else(|| key.annotation.clone())
    }

    pub fn type_target(&self, key: &RecordKey) -> Option<Id> {
        self.query.key_type(&self.receiver, key)?.symbol.clone()
    }
}

impl Server {
    pub(crate) fn typed_dict(&self, id: &Id) -> Option<&BTreeMap<String, RecordKey>> {
        self.documents
            .get(&id.0)?
            .foreign
            .get(&id.1)?
            .typed_dict
            .as_ref()
    }

    pub(crate) fn record_view(&self, uri: &str, token: usize) -> Option<RecordView<'_>> {
        let doc = self.documents.get(uri)?;
        let index = doc.index();
        let span = &index.tokens.get(token)?.span;
        let mut query = Query::new(self);
        let receiver = if let Some(owner) = index.flow.key_owners.get(span) {
            match owner {
                KeyOwner::Subscript(target) => query.expr(uri, target)?,
                KeyOwner::Callee(target) => {
                    let called = query.expr(uri, target)?;
                    query.lookup_receiver(&called)?
                }
            }
        } else if let Some(&callee) = index.named_args.get(&token) {
            let constructor = query.end(uri, callee)?;
            if !constructor.is_class() {
                return None;
            }
            self.typed_dict(constructor.symbol.as_ref()?)?;
            query.expr(uri, index.flow.calls.get(&callee)?)?
        } else {
            // The closing quote can still be missing. Recover only an
            // adjacent receiver, never an expression on a preceding line.
            if index.complete || span.end != doc.text.len() || token < 2 {
                return None;
            }
            let end = token - 2;
            let operation = index.token(token - 1);
            if !matches!(operation, "[" | "(") {
                return None;
            }
            if doc
                .text
                .get(index.tokens[end].span.end..span.start)?
                .contains(['\n', '\r'])
            {
                return None;
            }
            let target = query.end(uri, end)?;
            if operation == "(" {
                query.lookup_receiver(&target)?
            } else {
                target
            }
        };
        let owner = receiver.symbol.clone()?;
        let fields = query.typed_keys(&receiver)?;
        Some(RecordView {
            owner,
            fields,
            query,
            receiver,
        })
    }
}
