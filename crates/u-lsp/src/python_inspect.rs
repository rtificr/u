//! Opt-in inspection of trusted Python environments. The worker owns the
//! subprocess, pipe readers and the complete metadata-to-symbol conversion.
//! No Python operation runs on the JSON-RPC request thread.

use crate::{
    analysis::{SymbolKind as Kind, Token, TokenKind},
    document::Document,
    index::{Index, Parameter, Symbol},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::Duration,
};
pub use u_project::python_inspect::{Key, valid_module};

#[derive(Debug)]
pub struct Definition {
    pub source: Option<(PathBuf, u32)>,
    pub module: Option<String>,
    pub qualified: Option<String>,
    pub type_parameters: Vec<String>,
    pub instance_type: Option<String>,
    pub instance_method: bool,
    pub readonly: bool,
    /// A constructor label on a NamedTuple names the corresponding field.
    pub named_tuple: bool,
    /// A TypedDict describes string keys on a regular Python dictionary.
    /// They never enter the attribute index or the lexical name table.
    pub typed_dict: Option<BTreeMap<String, RecordKey>>,
    /// Declared tuple base on a class or a fixed layout for its named result.
    pub tuple_shape: Option<String>,
    pub return_hint_only: bool,
    pub return_parameter: Option<String>,
    pub signature_known: bool,
    pub overloads: Vec<Overload>,
    pub optional: Vec<bool>,
    pub param_docs: Vec<String>,
    pub annotations: Vec<String>,
}

#[derive(Debug)]
pub struct RecordKey {
    pub annotation: String,
    pub required: Option<bool>,
    pub readonly: bool,
    pub source: Option<(PathBuf, u32)>,
    pub selection: u_syntax::Span,
}

impl RecordKey {
    pub fn qualifiers(&self) -> &'static str {
        match (self.required, self.readonly) {
            (Some(true), true) => "required, ReadOnly",
            (Some(false), true) => "optional, ReadOnly",
            (None, true) => "ReadOnly",
            (Some(true), false) => "required",
            (Some(false), false) => "optional",
            (None, false) => "",
        }
    }
}

#[derive(Debug)]
pub struct Overload {
    pub signature: String,
    pub coroutine: bool,
    pub params: Vec<Parameter>,
    pub returns: Option<String>,
    pub tuple_shape: Option<String>,
    pub optional: Vec<bool>,
    pub param_docs: Vec<String>,
    pub annotations: Vec<String>,
}

pub struct Inspection {
    pub document: Document,
    pub truncated: bool,
    pub declarations: bool,
    pub dependencies: Vec<PathBuf>,
}

pub fn inspect(
    key: &Key,
    timeout: Duration,
    cancel: &AtomicBool,
    live: bool,
) -> Result<Inspection, String> {
    let result = u_project::python_inspect::inspect_editor(key, timeout, cancel, live)?;
    let module = result["module"].as_str().unwrap_or(&key.module).to_owned();
    metadata(&module, result)
}

fn metadata(module: &str, value: Value) -> Result<Inspection, String> {
    let declarations = value["declarations"] == true;
    let origin = if declarations {
        "Static declarations. The package was not imported."
    } else {
        "Signatures and documentation from the selected interpreter."
    };
    let mut source = format!("# Python module {module}\n# {origin}\n\n");
    let mut index = Index {
        is_interface: true,
        complete: true,
        module_name: Some(module.to_string()),
        ..Index::default()
    };
    let mut definitions = HashMap::new();
    for item in value["items"].as_array().ok_or("Missing Python metadata")? {
        append(&mut source, &mut index, &mut definitions, item, None, None);
    }
    // Inspected functions can return a sibling's tuple subclass. Index its
    // proven fields for the exact return path without exporting a new name
    // or shadowing a function such as torch.max with torch.return_types.max.
    for (path, item) in value["tuple_results"].as_object().into_iter().flatten() {
        let Some((owner, name)) = path.rsplit_once('.') else {
            continue;
        };
        if owner == module
            || owner.split('.').next() != module.split('.').next()
            || !valid_module(path)
            || item["kind"] != "class"
            || item["qualified"].as_str() != Some(path)
            || item["name"].as_str() != Some(name)
            || tuple_shape(item, "tuple_base").is_none()
            || index.named(path).next().is_some()
        {
            continue;
        }
        source.push_str(&format!("\n# Result type {path}\n"));
        append(
            &mut source,
            &mut index,
            &mut definitions,
            item,
            None,
            Some(path),
        );
    }
    for s in &mut index.symbols {
        s.scope = 0..source.len() + 1;
    }
    let mut document = Document::new(source, None);
    document.set_index(index);
    document.foreign = definitions;
    document.module_source = value["source"].as_str().map(PathBuf::from);
    Ok(Inspection {
        document,
        truncated: value["truncated"] == true,
        declarations,
        dependencies: value["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(PathBuf::from)
            .take(64)
            .collect(),
    })
}

fn params(item: &Value) -> impl Iterator<Item = &Value> {
    item["parameters"].as_array().into_iter().flatten()
}

fn parameters(item: &Value) -> Vec<Parameter> {
    params(item)
        .filter_map(|p| {
            use u_syntax::ParameterKind;
            let label = p["label"].as_str().or_else(|| p.as_str())?;
            let name = p["name"]
                .as_str()
                .unwrap_or_else(|| label.split([':', '=']).next().unwrap_or_default().trim());
            let kind = match p["kind"].as_str() {
                Some("POSITIONAL_ONLY") => ParameterKind::PositionalOnly,
                Some("VAR_POSITIONAL") => ParameterKind::VarPositional,
                Some("VAR_KEYWORD") => ParameterKind::VarKeyword,
                Some("KEYWORD_ONLY") => ParameterKind::KeywordOnly,
                _ => ParameterKind::PositionalOrNamed,
            };
            Some(Parameter {
                name: name.into(),
                label: label.into(),
                kind,
            })
        })
        .collect()
}

fn optional(item: &Value) -> Vec<bool> {
    params(item).map(|p| p["optional"] == true).collect()
}

fn strings(item: &Value, field: &str) -> Vec<String> {
    params(item)
        .map(|p| p[field].as_str().unwrap_or_default().into())
        .collect()
}

// An async def's annotation describes what awaiting it produces. Calling
// it from U creates a coroutine, even if it returns one of its arguments.
// Keep the declaration text separate from the value used for inference.
fn call_result(item: &Value, coroutine: bool) -> Option<String> {
    let result = item["awaited"]
        .as_str()
        .or_else(|| item["returns"].as_str())
        .filter(|s| !s.is_empty());
    if coroutine {
        let inner = result.unwrap_or("Any");
        Some(format!("typing.Coroutine[Any, Any, {inner}]"))
    } else {
        result.map(str::to_owned)
    }
}

fn tuple_shape(item: &Value, key: &str) -> Option<String> {
    item[key]
        .as_str()
        .filter(|s| {
            item["async"] != true && s.len() <= 4096 && s.starts_with("tuple[") && s.ends_with(']')
        })
        .map(str::to_owned)
}

fn overloads(item: &Value) -> Vec<Overload> {
    item["overloads"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let coroutine = entry["async"] == true;
            Some(Overload {
                signature: entry["signature"].as_str()?.to_owned(),
                coroutine,
                params: parameters(entry),
                returns: call_result(entry, coroutine),
                tuple_shape: tuple_shape(entry, "tuple_hint"),
                optional: optional(entry),
                param_docs: strings(entry, "doc"),
                annotations: strings(entry, "annotation"),
            })
        })
        .collect()
}

fn location(item: &Value) -> Option<(PathBuf, u32)> {
    let path = PathBuf::from(item["source"].as_str()?);
    let line = item["line"]
        .as_u64()
        .unwrap_or_default()
        .min(u32::MAX as u64) as u32;
    path.is_absolute().then_some((path, line))
}

fn typed_dict(source: &mut String, item: &Value) -> Option<BTreeMap<String, RecordKey>> {
    if item["typed_dict"] != true {
        return None;
    }
    let mut keys = BTreeMap::new();
    for field in item["typed_dict_keys"]
        .as_array()
        .into_iter()
        .flatten()
        .take(256)
    {
        let Some(name) = field["name"].as_str().filter(|s| s.len() <= 512) else {
            continue;
        };
        let annotation = field["returns"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.contains(['\n', '\r']))
            .unwrap_or("Any");
        source.push_str("    # key ");
        let start = source.len();
        source.push_str(&format!("{name:?}"));
        let key = RecordKey {
            annotation: annotation.to_owned(),
            required: field["required"].as_bool(),
            readonly: field["readonly"] == true,
            source: location(field),
            selection: start..source.len(),
        };
        source.push_str(&format!(": {annotation}"));
        if !key.qualifiers().is_empty() {
            source.push_str(&format!(" ({})", key.qualifiers()));
        }
        source.push('\n');
        keys.insert(name.to_owned(), key);
    }
    Some(keys)
}

/// Build a read-only virtual Python listing and its index in the same pass.
/// Python signatures retain their defaults, keyword-only and variadic markers.
fn append(
    source: &mut String,
    index: &mut Index,
    definitions: &mut HashMap<usize, Definition>,
    item: &Value,
    parent: Option<usize>,
    result_path: Option<&str>,
) {
    let Some(name) = item["name"].as_str() else {
        return;
    };
    if !valid_module(name) || name.contains('.') {
        return;
    }
    let kind = match item["kind"].as_str() {
        Some("function") if parent.is_some() => Kind::Method,
        Some("function") => Kind::Function,
        Some("class") => Kind::Class,
        Some("module") => Kind::Module,
        _ if parent.is_some() => Kind::Field,
        _ => Kind::Constant,
    };
    let doc = item["doc"].as_str().unwrap_or_default();
    let signature = item["signature"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(if kind.is_function() { "(...)" } else { "" });
    let params = parameters(item);
    let indent = if parent.is_some() { "    " } else { "" };
    let coroutine = item["async"] == true;
    let overloads = overloads(item);
    let mixed = overloads.iter().any(|o| o.coroutine != coroutine);
    let ty = if mixed {
        None
    } else {
        call_result(item, coroutine)
    };
    let start = source.len();
    source.push_str(indent);
    let prefix = match kind {
        Kind::Class => "class ",
        Kind::Function | Kind::Method if coroutine => "async def ",
        Kind::Function | Kind::Method => "def ",
        Kind::Module => "import ",
        _ => "",
    };
    source.push_str(prefix);
    let selection = source.len()..source.len() + name.len();
    source.push_str(name);
    let mut label = if kind.is_function() || kind == Kind::Class {
        if kind == Kind::Class {
            source.push(':');
        } else {
            source.push_str(signature);
            source.push_str(": ...");
        }
        format!("{prefix}{name}{signature}")
    } else if let Some(ty) = &ty {
        source.push_str(&format!(": {ty}"));
        format!("{name}: {ty}")
    } else {
        format!("{prefix}{name}")
    };
    let readonly = kind == Kind::Field && item["readonly"] == true;
    if readonly {
        let note = "  # read-only on instances";
        source.push_str(note);
        label.push_str(note);
    }
    source.push('\n');
    if let Some(summary) = doc.lines().next().filter(|line| !line.trim().is_empty()) {
        source.push_str(indent);
        if kind == Kind::Class {
            source.push_str("    ");
        }
        source.push_str("# ");
        source.extend(summary.chars().take(300));
        source.push('\n');
    }
    let id = index.symbols.len();
    if name == "__call__"
        && kind == Kind::Method
        && item["binding"] == "instance"
        && !coroutine
        && !mixed
        && let Some(delegate) = item["delegate"].as_str()
        && crate::analysis::is_label(delegate)
    {
        index.flow.python_delegates.insert(id, delegate.into());
    }
    index.declarations.insert(index.tokens.len(), id);
    index.tokens.push(Token {
        kind: TokenKind::Ident,
        text: name.to_owned(),
        span: selection.clone(),
    });
    if result_path.is_none() {
        index.names.entry(name.into()).or_default().push(id);
    }
    // An imported class can be re-exported under a different name. Its
    // canonical path is a separate key, never a U identifier or a new import.
    let qualified = item["qualified"]
        .as_str()
        .filter(|path| kind == Kind::Class && path.contains('.') && valid_module(path));
    if let Some(path) = qualified {
        index.names.entry(path.into()).or_default().push(id);
    }
    index.symbols.push(Symbol {
        name: result_path.unwrap_or(name).to_owned(),
        kind,
        selection,
        range: start..source.len(),
        scope: 0..0,
        element_scope: None,
        parent,
        public: result_path.is_none() && item["private"] != true,
        owner: parent.map(|id| index.symbols[id].name.clone()),
        signature: label,
        params,
        documentation: doc.to_owned(),
        ty,
        initializer: None,
    });
    let keys = if kind == Kind::Class {
        typed_dict(source, item)
    } else {
        None
    };
    definitions.insert(
        id,
        Definition {
            qualified: qualified.map(str::to_owned),
            type_parameters: item["type_parameters"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            instance_type: item["instance_type"].as_str().map(str::to_owned),
            instance_method: item["binding"] == "instance",
            readonly,
            named_tuple: kind == Kind::Class && item["named_tuple"] == true,
            typed_dict: keys,
            tuple_shape: tuple_shape(
                item,
                if kind == Kind::Class {
                    "tuple_base"
                } else {
                    "tuple_hint"
                },
            ),
            return_parameter: item["return_parameter"]
                .as_str()
                .filter(|_| !coroutine && !mixed)
                .map(str::to_owned),
            return_hint_only: item["return_hint_only"] == true,
            signature_known: item["signature_known"] == true
                && item["parameters_truncated"] != true,
            overloads,
            optional: optional(item),
            param_docs: strings(item, "doc"),
            annotations: strings(item, "annotation"),
            source: location(item),
            module: item["module"]
                .as_str()
                .filter(|s| valid_module(s))
                .map(str::to_owned),
        },
    );
    if kind == Kind::Class && parent.is_none() {
        // TypedDict exposes genuine dict methods here. Its declared keys
        // use the separate map above, including keys named get or items.
        let members = item["members"].as_array();
        if members.is_none_or(|items| items.is_empty()) {
            source.push_str("    ...\n");
        }
        for member in members.into_iter().flatten() {
            append(source, index, definitions, member, Some(id), None);
        }
        index.symbols[id].range.end = source.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sibling_result_records_stay_in_their_defining_namespace() {
        let result = |path| {
            json!({
                "name": "peak", "kind":"class", "qualified":path, "tuple_base":"tuple[int, str]",
                "members":[{"name":"values","kind":"value","returns":"int","readonly":true}]
            })
        };
        let doc = metadata(
            "lab",
            json!({
                "items": [{"name":"peak","kind":"function","returns":"lab.results.peak"}],
                "tuple_results": {
                    "lab.results.peak":result("lab.results.peak"),
                    "lab.other.peak":result("lab.other.peak"),
                    "lab.mismatch.peak":result("lab.other.peak"),
                    "foreign.results.peak":result("foreign.results.peak"),
                }
            }),
        )
        .unwrap()
        .document;
        let index = doc.index();
        assert_eq!(index.named("peak").collect::<Vec<_>>(), [0]);
        assert_eq!(index.local("peak", 0), Some(0));
        assert_eq!(index.symbols[0].kind, Kind::Function);
        assert_eq!(index.named("values").count(), 2);
        assert_eq!(index.local("values", 0), None);
        for path in ["lab.results.peak", "lab.other.peak"] {
            let id = index.named(path).next().unwrap();
            let class = &index.symbols[id];
            assert!(!class.public);
            assert_eq!(class.name, path);
            assert_eq!(
                doc.foreign[&id].tuple_shape.as_deref(),
                Some("tuple[int, str]")
            );
            let field = index
                .named("values")
                .find(|&f| index.symbols[f].parent == Some(id))
                .unwrap();
            assert_eq!(index.symbols[field].owner.as_deref(), Some(path));
            assert!(doc.foreign[&field].readonly);
        }
        assert!(index.named("foreign.results.peak").next().is_none());
        assert!(index.named("lab.mismatch.peak").next().is_none());
    }

    #[test]
    fn signatures_and_documentation_keep_native_details() {
        let inspection=metadata("example",json!({"items":[
            {"name":"run","kind":"function","signature":"(value, *, verbose=False)","parameters":["value","verbose=False"],"doc":"Run it."},
            {"name":"Model","kind":"class","members":[{"name":"fit","kind":"function","signature":"(x)","parameters":["x"]}]},
            {"name":"answer","kind":"value","returns":"int","line":41,"source":"/site/demo.py"}]})).unwrap();
        let doc = inspection.document;
        assert!(doc.text.contains("def run(value, *, verbose=False)"));
        assert!(doc.text.contains("def fit(x)"));
        assert!(doc.text.contains("answer: int"));
        assert_eq!(doc.index().symbols[2].owner.as_deref(), Some("Model"));
        assert_eq!(doc.foreign[&3].source.as_ref().unwrap().1, 41);
    }

    #[test]
    fn coroutine_calls_wrap_the_awaited_value_and_preserve_source_signatures() {
        let doc = metadata(
            "batches",
            json!({"items": [
                {"name":"load","kind":"function","async":true,"signature":"(x) -> Batch",
                 "returns":"Batch","return_parameter":"x"},
                {"name":"flush","kind":"function","async":true,"signature":"()"},
                {"name":"choose","kind":"function","returns":"str","overloads":[
                    {"signature":"(x: str) -> str","returns":"str"},
                    {"signature":"(x: int) -> str","async":true,"returns":"str"}
                ]}
            ]}),
        )
        .unwrap()
        .document;
        assert!(doc.text.contains("async def load(x) -> Batch: ..."));
        assert_eq!(
            doc.index().symbols[0].ty.as_deref(),
            Some("typing.Coroutine[Any, Any, Batch]")
        );
        assert_eq!(
            doc.index().symbols[1].ty.as_deref(),
            Some("typing.Coroutine[Any, Any, Any]")
        );
        assert!(doc.foreign[&0].return_parameter.is_none());
        assert!(doc.index().symbols[2].ty.is_none());
        let variants = &doc.foreign[&2].overloads;
        assert_eq!(variants[0].returns.as_deref(), Some("str"));
        assert_eq!(
            variants[1].returns.as_deref(),
            Some("typing.Coroutine[Any, Any, str]")
        );
    }

    #[test]
    fn standard_library_produces_metadata() {
        let key = Key {
            module: "types".to_owned(),
            directory: std::env::current_dir().unwrap(),
            interpreter: u_project::python_interpreter(std::path::Path::new(".")),
        };
        let doc = inspect(
            &key,
            Duration::from_secs(10),
            &AtomicBool::new(false),
            false,
        )
        .unwrap()
        .document;
        assert!(doc.text.contains("class SimpleNamespace"));
        assert!(doc.index().named("SimpleNamespace").next().is_some());
    }
}
