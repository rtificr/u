//! Trusted Python records over the same framed protocol used by editors.
use super::flow::{includes, spot};
use super::*;

const TYPES: &str = r#"from typing import NamedTuple, TypedDict, Generic, TypeVar, Required, NotRequired, ReadOnly
T = TypeVar("T")
class Item:
    def score(self) -> int: ...
class Label:
    def render(self) -> str: ...
class Row(NamedTuple, Generic[T]):
    item: T
    label: Label
    weight: float = 1.0
    def name(self) -> str: ...
class Twin(NamedTuple):
    left: Item
    right: Item
class Batch(TypedDict, Generic[T]):
    row: Row[T]
    label: Label
    extra: NotRequired[Item]
    mode: ReadOnly[str]
class Train(Batch[Item]):
    epochs: int
Conf = TypedDict("Conf", {"first-key": Item, "path": str, "e'val": Label, "get": Item, "a\\b": Label, "🎯head": Item})
Point = NamedTuple("Point", [("id", Item), ("weight", float)])
def rows() -> list[Row[Item]]: ...
def twins() -> Twin: ...
def batch() -> Batch[Item]: ...
def config() -> Conf: ...
def train() -> Train: ...
def process(row: Item, label: Label, weight: float) -> Item: ...
"#;

fn inspect(root: &Path, suffix: &str, source: &str) -> (Client, String) {
    fs::write(root.join(format!("samples.{suffix}")), TYPES).unwrap();
    if suffix == "pyi" {
        fs::write(
            root.join("samples.py"),
            "raise RuntimeError('stub must stay static')\n",
        )
        .unwrap();
    }
    let mut c = Client::with_capabilities(
        root,
        json!({"workspaceTrusted":true}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let uri = c.open(&root.join("main.u"), source);
    assert_eq!(c.inspect("samples")["errors"], json!([]));
    let status = c.call("u/pythonStatus", json!({"uri":uri}));
    assert_eq!(status["loaded"], json!(["samples"]), "{status}");
    assert_eq!(
        status["declarations"],
        if suffix == "pyi" {
            json!(["samples"])
        } else {
            json!([])
        },
        "{status}"
    );
    (c, uri)
}

fn item(c: &mut Client, here: Value, name: &str) -> Value {
    let reply = c.call("textDocument/completion", here);
    reply["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["label"] == name)
        .unwrap_or_else(|| panic!("missing {name}, {:?}", labels(&reply)))
        .clone()
}

#[test]
fn named_tuples_retain_attribute_identity_and_ordered_generic_slots() {
    let source = concat!(
        "use samples as s\n",
        "class Item { fn unrelated() -> int: 1 }\n",
        "let row = s.Row(s.Item(), label: s.Label())\n",
        "row.item.score()\n",
        "row.label.render()\n",
        "row.name().upper()\n",
        "let first, ...middle, last = row\n",
        "first.score()\nmiddle[0].render()\nlast.add(2.0)\n",
        "row[- 2].render()\n",
        "row[::-1][2].score()\n",
        "row[1:][0].render()\n",
        "row[-1:-4:-2][1].score()\n",
        "s.rows()[0].item.score()\n",
        "s.Point(s.Item(), 2.0)[0].score()\n",
        "for x in s.twins() { x.score() }\n",
        "s.process(...row).score()\n",
        "let make = s.Row\n",
        "let count = 0\n",
        "row[count].unknown()\n",
        "for mixed in row { mixed.unknown() }\n",
        "s.Row.label.unknown()\n",
        "s.twins()['left'].unknown()\n",
    );
    for suffix in ["pyi", "py"] {
        let root = tempfile::tempdir().unwrap();
        let module = root.path().join(format!("samples.{suffix}"));
        let (mut c, uri) = inspect(root.path(), suffix, source);
        assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
        let at = |marker| spot(&uri, source, marker);
        let signature = c.call("textDocument/signatureHelp", at("label: §s.Label()"));
        let form = &signature["signatures"][0];
        assert_eq!(signature["activeParameter"], 1, "{signature}");
        assert_eq!(form["parameters"].as_array().unwrap().len(), 3);
        for (arg, name) in form["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .zip(["item:", "label:", "weight:"])
        {
            assert!(
                arg["label"].as_str().unwrap().starts_with(name),
                "{signature}"
            );
        }
        let ctor = item(&mut c, at("make = s.R§ow"), "Row");
        assert_eq!(ctor["insertText"], "Row(${1:item}, ${2:label})$0", "{ctor}");
        let choices = c.call("textDocument/completion", at("row.§item.score()"));
        assert!(!labels(&choices).contains(&"__init__"), "{choices}");
        let hover = c.call("textDocument/hover", at("row.i§tem.score()"));
        let text = hover["contents"]["value"].as_str().unwrap();
        assert!(
            text.contains("item: Item") && text.contains("read-only"),
            "{hover}"
        );
        for (marker, method, line) in [
            ("let ro§w =", "typeDefinition", 6),
            ("row.i§tem.score()", "definition", 7),
            ("row.i§tem.score()", "typeDefinition", 2),
            ("lab§el: s.Label()", "definition", 8),
        ] {
            let target = c.call(&format!("textDocument/{method}"), at(marker));
            assert_eq!(target[0]["uri"], file(&module), "{marker}: {target}");
            assert_eq!(
                target[0]["range"]["start"]["line"], line,
                "{marker}: {target}"
            );
        }
        for marker in [
            "row[count].§unknown",
            "mixed.§unknown",
            "s.Row.label.§unknown",
            "s.twins()['left'].§unknown",
        ] {
            let fields = c.call("textDocument/completion", at(marker));
            assert!(
                !labels(&fields)
                    .iter()
                    .any(|n| matches!(*n, "score" | "unrelated" | "render")),
                "{marker}: {fields}"
            );
        }
        // A trailing dot disables checker results. Preserve slot identity
        // even while an earlier member access is being edited.
        let partial = source.replace("middle[0].render()", "middle[0].");
        for (i, text) in [source, &partial].into_iter().enumerate() {
            if i > 0 {
                c.change(&uri, text, 2);
            }
            for (marker, name) in [
                ("row.item.§score()", "score"),
                ("row.label.§render()", "render"),
                ("row.name().§upper", "toUppercase"),
                ("first.§score()", "score"),
                ("middle[0].§", "render"),
                ("last.§add", "add"),
                ("row[- 2].§render", "render"),
                ("row[::-1][2].§score", "score"),
                ("row[1:][0].§render", "render"),
                ("row[-1:-4:-2][1].§score", "score"),
                ("s.rows()[0].item.§score", "score"),
                ("2.0)[0].§score", "score"),
                ("x.§score()", "score"),
                ("...row).§score", "score"),
            ] {
                includes(&mut c, &uri, text, marker, name);
            }
        }
        c.finish();
    }
}

#[test]
fn named_tuple_diagnostics_follow_constructor_shape_and_instance_writes() {
    let text = concat!(
        "use samples as s\n",
        "let row = s.Row(s.Item(), s.Label())\n",
        "row.item = s.Item()\n",
        "let alias = row\n",
        "alias.weight += 1.0\n",
        "s.Row(s.Item())\n",
        "s.Row(s.Item(), s.Label(), wieght: 2.0)\n",
        "s.Row(s.Item(), s.Label(), 1.0, 2.0)\n",
        "s.Row(s.Item(), item: s.Item(), label: s.Label())\n",
        "s.Row.label = s.Label()\n",
        "s.rows()[0].item = s.Item()\n",
        "let batch = s.Batch(unknown: 3)\n",
        "batch[\"mode\"] = \"train\"\n",
    );
    for suffix in ["pyi", "py"] {
        let root = tempfile::tempdir().unwrap();
        let (c, uri) = inspect(root.path(), suffix, text);
        let mut issues = c
            .diagnostics(&uri)
            .into_iter()
            .filter(|d| d["source"] == "u-python")
            .collect::<Vec<_>>();
        issues.sort_by_key(|d| d["range"]["start"]["line"].as_u64());
        assert_eq!(issues.len(), 6, "{suffix}: {issues:?}");
        for (issue, (line, code)) in issues.iter().zip([
            (2, "readonly-field"),
            (4, "readonly-field"),
            (5, "missing-argument"),
            (6, "unknown-keyword"),
            (7, "extra-positional"),
            (8, "duplicate-argument"),
        ]) {
            assert_eq!(issue["code"], format!("python.{code}"), "{issues:?}");
            assert_eq!(issue["range"]["start"]["line"], line, "{issue}");
        }
        assert_eq!(issues[3]["data"]["edit"]["newText"], "weight");
        c.finish();
    }
}

#[test]
fn typed_dicts_follow_keys_without_inventing_attributes_or_runtime_requirements() {
    let source = concat!(
        "use samples as s\n",
        "class Item { fn wrong() -> int: 1 }\n",
        "let data = s.batch()\n",
        "data[\"row\"].item.score()\n",
        "data.get('label').render()\n",
        "data.get(\"extra\", s.Item()).score()\n",
        "data[\"mode\"].upper()\n",
        "for key in data { key.upper() }\n",
        "for name in data.keys() { name.lower() }\n",
        "for k, v in data.items() { k.upper()\nv.unknown() }\n",
        "let fetch = data.get\n",
        "fetch(\"extra\").score()\n",
        "data.copy().pop(\"label\").render()\n",
        "data.setdefault(\"row\").item.score()\n",
        "let cfg = s.config()\n",
        "cfg[\"first-key\"].score()\n",
        "cfg[\"e'val\"].render()\n",
        "cfg.get(\"get\").score()\n",
        "cfg[\"a\\\\b\"].render()\n",
        "let row = s.Row(s.Item(), s.Label())\n",
        "let built = s.Batch(row: row, mode: \"train\")\n",
        "built[\"row\"].item.score()\n",
        "s.train()['row'].item.score()\n",
        "s.train().get('epochs').add(1)\n",
        "let make = s.Batch\n",
        "let key = \"extra\"\n",
        "data[key].unknown()\n",
        "data[\"missing\"].unknown()\n",
        "data.get(\"extra\", s.Label()).unknown()\n",
        "data.row\n",
        "s.Batch.mode\n",
        "fn shadow(data: any) { data['extra'].unknown() }\n",
    );
    for suffix in ["pyi", "py"] {
        let root = tempfile::tempdir().unwrap();
        let module = root.path().join(format!("samples.{suffix}"));
        let (mut c, uri) = inspect(root.path(), suffix, source);
        assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
        let at = |marker| spot(&uri, source, marker);
        for (marker, expected) in [
            ("data[\"row\"].item.§score", "score"),
            ("'label').§render", "render"),
            ("s.Item()).§score", "score"),
            ("data[\"mode\"].§upper", "toUppercase"),
            ("key.§upper", "toUppercase"),
            ("name.§lower", "toLowercase"),
            ("k.§upper", "toUppercase"),
            ("data.§get('label')", "get"),
            ("fetch(\"extra\").§score", "score"),
            ("pop(\"label\").§render", "render"),
            ("setdefault(\"row\").item.§score", "score"),
            ("cfg.get(\"get\").§score", "score"),
            ("cfg[\"a\\\\b\"].§render", "render"),
            ("\"first-key\"].§score", "score"),
            ("\"e'val\"].§render", "render"),
            ("built[\"row\"].item.§score", "score"),
            ("s.train()['row'].item.§score", "score"),
            ("'epochs').§add", "add"),
        ] {
            includes(&mut c, &uri, source, marker, expected);
        }
        for marker in [
            "data.§row",
            "v.§unknown",
            "s.Batch.§mode",
            "data[key].§unknown",
            "data[\"missing\"].§unknown",
            "s.Label()).§unknown",
            "'extra'].§unknown",
        ] {
            let choices = c.call("textDocument/completion", at(marker));
            assert!(
                !labels(&choices).iter().any(|n| matches!(
                    *n,
                    "row" | "mode" | "extra" | "label" | "wrong" | "score" | "render"
                )),
                "{marker}: {choices}"
            );
        }
        let help = c.call(
            "textDocument/signatureHelp",
            at("get(\"extra\", §s.Item())"),
        );
        assert_eq!(help["activeParameter"], 1, "{help}");
        assert!(
            help["signatures"][0]["label"]
                .as_str()
                .is_some_and(|s| s.contains("get(key, default=None, /)")),
            "{help}"
        );
        let ctor = item(&mut c, at("make = s.B§atch"), "Batch");
        assert_eq!(ctor["insertText"], "Batch($0)");
        let arg = item(&mut c, at("Batch(ro§w:"), "row:");
        assert_eq!(arg["insertText"], "row");
        assert!(
            c.call("textDocument/signatureHelp", at("Batch(§row:"))
                .is_null()
        );
        for (marker, expected) in [
            ("data[\"r§ow\"]", "Row<Item> (required)"),
            ("get(\"e§xtra\", s.Item())", "Item (optional)"),
            ("fetch(\"ex§tra\")", "Item (optional)"),
            ("pop(\"la§bel\")", "Label (required)"),
            ("data[\"m§ode\"]", "str (required, ReadOnly)"),
            ("Batch(r§ow:", "Row<Item> (required)"),
        ] {
            let hover = c.call("textDocument/hover", at(marker));
            assert!(
                hover["contents"]["value"]
                    .as_str()
                    .is_some_and(|s| s.contains(expected)),
                "{suffix}: {marker}: {hover}"
            );
            assert!(c.call("textDocument/prepareRename", at(marker)).is_null());
        }
        for (marker, method, line) in [
            ("data[\"r§ow\"]", "definition", 15),
            ("Batch(r§ow:", "definition", 15),
            ("data[\"r§ow\"]", "typeDefinition", 6),
            ("get('lab§el')", "typeDefinition", 4),
        ] {
            let result = c.call(&format!("textDocument/{method}"), at(marker));
            assert_eq!(
                result[0]["uri"],
                file(&module),
                "{suffix} {marker}: {result}"
            );
            assert_eq!(result[0]["range"]["start"]["line"], line, "{result}");
        }
        c.finish();
    }
}

#[test]
fn typed_dict_key_completion_replaces_only_the_literal_contents_and_obeys_trust() {
    let source = "use samples as s\nlet data = s.batch()\nlet cfg = s.config()\n";
    let root = tempfile::tempdir().unwrap();
    let (mut c, uri) = inspect(root.path(), "pyi", source);
    for (i, (tail, name, new_text, range_start, range_end)) in [
        ("data[\"ro§w\"]", "row", "row", 6, 9),
        ("data[\"ro§", "row", "row\"", 6, 8),
        ("data.get('e§')", "extra", "extra", 10, 11),
        ("data.get(\"la§", "label", "label\"", 10, 12),
        ("cfg['e§']", "e'val", "e\\'val", 5, 6),
        ("cfg['a§']", "a\\b", "a\\\\b", 5, 6),
        ("cfg['🎯§h']", "🎯head", "🎯head", 5, 8),
        ("data.pop('l§')", "label", "label", 10, 11),
        ("data.setdefault('m§')", "mode", "mode", 17, 18),
        ("let fetch = data.get\nfetch('e§')", "extra", "extra", 7, 8),
        ("cfg[r\"f§\"]", "first-key", "first-key", 6, 7),
        ("s.batch()[\"m§", "mode", "mode\"", 11, 12),
        ("data.copy().get(\"m§", "mode", "mode\"", 17, 18),
        ("[data][0][\"m§", "mode", "mode\"", 11, 12),
        ("s.config()[r\"f§", "first-key", "first-key\"", 13, 14),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{source}{}", tail.replace('§', ""));
        c.change(&uri, &text, i as u32 + 2);
        let completion = item(&mut c, spot(&uri, &text, tail), name);
        assert_eq!(
            completion["textEdit"]["newText"], new_text,
            "{tail}: {completion}"
        );
        assert_eq!(
            completion["textEdit"]["range"],
            range(
                3 + tail.matches('\n').count() as u32,
                range_start,
                range_end
            ),
            "{tail}: {completion}"
        );
    }
    for (i, tail) in [
        "print('ro§')",
        "['ro§']",
        "s.Batch['ro§']",
        "let d = data\n['ro§']",
        "data.get('label', 'ro§')",
        "data.update('ro§')",
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{source}{}", tail.replace('§', ""));
        c.change(&uri, &text, i as u32 + 20);
        let choices = c.call("textDocument/completion", spot(&uri, &text, tail));
        assert!(labels(&choices).is_empty(), "{tail}: {choices}");
    }
    let methods = format!("{source}data.");
    c.change(&uri, &methods, 38);
    let at = spot(&uri, &methods, "data.§");
    assert_eq!(
        item(&mut c, at.clone(), "get")["insertText"],
        "get(${1:key})$0"
    );
    // CPython may provide documentation without a signature for pop.
    let pop = item(&mut c, at, "pop");
    if pop["detail"] == "def pop(...)" {
        assert_eq!(pop["insertText"], "pop($0)");
    }
    let text = format!("{source}data[\"mode\"]");
    c.change(&uri, &text, 40);
    let here = spot(&uri, &text, "[\"m§ode\"]");
    assert_eq!(item(&mut c, here.clone(), "mode")["kind"], 10);
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"workspaceTrusted":false}}),
    );
    c.sync(&uri);
    assert!(labels(&c.call("textDocument/completion", here.clone())).is_empty());
    assert!(c.call("textDocument/definition", here).is_null());
    c.finish();
}

#[test]
fn inherited_records_resolve_only_inspected_types_and_refresh_after_a_sibling_edit() {
    let source = concat!(
        "use pkg as p\n",
        "use pkg.base as b\n",
        "class Row { fn unrelated() -> int: 1 }\n",
        "let train = p.train()\n",
        "train[\"row\"].item.score()\n",
        "train.get(\"label\").render()\n",
        "train[\"new_key\"].render()\n",
    );
    for suffix in ["pyi", "py"] {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("pkg");
        fs::create_dir(&package).unwrap();
        let base = package.join(format!("base.{suffix}"));
        fs::write(&base, TYPES).unwrap();
        fs::write(
            package.join(format!("__init__.{suffix}")),
            concat!(
                "from .base import Batch as Config, Item\n",
                "class Train(Config[Item]):\n",
                "    epochs: int\n",
                "def train() -> Train: ...\n"
            ),
        )
        .unwrap();
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let uri = c.open(&root.path().join("main.u"), source);
        assert_eq!(c.inspect("pkg")["errors"], json!([]));
        let at = |marker| spot(&uri, source, marker);
        let key = at("train[\"r§ow\"]");
        let target = c.call("textDocument/definition", key.clone());
        assert_eq!(target[0]["uri"], file(&base), "{target}");
        assert_eq!(target[0]["range"]["start"]["line"], 15);
        // Neither a same-name U class nor a Python import awaiting explicit
        // inspection should supply members for the qualified sibling type.
        assert!(c.call("textDocument/typeDefinition", key.clone()).is_null());
        let fields = c.call("textDocument/completion", at("train[\"row\"].§item"));
        assert!(
            !labels(&fields)
                .iter()
                .any(|n| matches!(*n, "item" | "unrelated"))
        );
        assert_eq!(
            c.call("u/pythonStatus", json!({"uri":uri}))["loaded"],
            json!(["pkg"])
        );
        assert_eq!(c.inspect("pkg.base")["errors"], json!([]));
        includes(&mut c, &uri, source, "item.§score", "score");
        includes(&mut c, &uri, source, "\"label\").§render", "render");
        let target = c.call("textDocument/typeDefinition", key.clone());
        assert_eq!(target[0]["uri"], file(&base), "{target}");
        assert_eq!(target[0]["range"]["start"]["line"], 6);
        fs::write(&base, TYPES.replace("row: Row[T]", "new_key: Label")).unwrap();
        c.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes":[{"uri":file(&base),"type":2}]}),
        );
        assert!(c.call("textDocument/hover", key.clone()).is_null());
        assert_eq!(c.inspect("pkg")["errors"], json!([]));
        assert_eq!(c.inspect("pkg.base")["errors"], json!([]));
        assert!(c.call("textDocument/definition", key).is_null());
        includes(&mut c, &uri, source, "\"new_key\"].§render", "render");
        c.finish();
    }
}

#[test]
#[ignore = "requires installed torch and numpy in the project Python environment"]
fn project_environment_record_fields_keep_tensor_and_array_members() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("samples.pyi"),
        concat!(
            "from typing import NamedTuple, TypedDict\n",
            "import torch as t\n",
            "import numpy as np\n",
            "class Embedding(NamedTuple):\n",
            "    logits: t.Tensor\n",
            "    labels: np.ndarray\n",
            "class Batch(TypedDict):\n",
            "    item: Embedding\n",
            "    weights: t.Tensor\n",
            "def batch() -> Batch: ...\n",
        ),
    )
    .unwrap();
    let source = concat!(
        "use samples as s\n",
        "use torch as t\n",
        "use numpy as np\n",
        "let batch = s.batch()\n",
        "let rec = batch[\"item\"]\n",
        "let logits, labels = rec\n",
        "rec.logits.relu()\n",
        "batch.get(\"item\")[1].reshape([1])\n",
        "batch[\"weights\"].relu()\n",
        "logits.contiguous()\n",
        "labels.shape\n",
    );
    let mut c = Client::project(
        root.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true,"pythonInspectionTimeout":60}),
    );
    let uri = c.open(&root.path().join("train.u"), source);
    super::libraries::wait_for_packages(&mut c, &uri, &["samples", "torch", "numpy"]);
    for (marker, expected) in [
        ("rec.logits.§relu", "relu"),
        ("[1].§reshape", "reshape"),
        ("\"weights\"].§relu", "relu"),
        ("logits.§contiguous", "contiguous"),
        ("labels.§shape", "shape"),
    ] {
        includes(&mut c, &uri, source, marker, expected);
    }
    c.finish();
}
