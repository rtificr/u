//! End-to-end call diagnostics use the real Python worker and JSON-RPC.
use super::*;

const MODULE: &str = r#"
from typing import overload

def train(text: str, /, *, count: int = 1): pass
def pair(a, b=1): pass
def required(*, value): pass
def many(first, /, *args, mode, **kwargs): pass
def ambiguous(*, cost=1, coat=1): pass
def ordered(left, right, /): pass

@overload
def choose(a: str) -> str: ...
@overload
def choose(a: int, b: int) -> int: ...
def choose(*args): pass

class Runner:
    def __init__(self, required, /): pass
    def step(self, x, /, *, scale=1): pass
    @staticmethod
    def static(x): pass
    @classmethod
    def create(cls, value): return cls(value)
"#;

fn python_warnings(c: &Client, uri: &str) -> Vec<Value> {
    c.diagnostics(uri)
        .into_iter()
        .filter(|p| p["source"] == "u-python")
        .collect()
}

fn fixes(c: &mut Client, uri: &str, problem: &Value) -> Value {
    c.call(
        "textDocument/codeAction",
        json!({
            "textDocument":{"uri":uri}, "range":problem["range"],
            "context":{"only":["quickfix"],"diagnostics":[problem]}
        }),
    )
}

#[test]
fn readonly_python_fields_require_an_unambiguous_instance_and_trust() {
    let module = r#"
from typing import overload
class Frozen:
    @property
    def total(self) -> int: ...
    @property
    def editable(self) -> int: ...
    @editable.setter
    def editable(self, value: int) -> None: ...
class Mutable:
    total: int
class Selected:
    @overload
    def __init__(self, arg: int) -> None: ...
    @overload
    def __init__(self, arg: str) -> None: ...
    def __init__(self, arg): ...
    @property
    def total(self) -> int: ...
def estimate() -> Frozen: ...
@overload
def choose(arg: int) -> Frozen: ...
@overload
def choose(arg: str) -> Mutable: ...
def choose(arg): ...
"#;
    let source = concat!(
        "use records as m\n",
        "use records.{Frozen as Result, Mutable as Other}\n",
        "let x = m.Frozen()\n",
        "x.total = 1\n",
        "let alias = x\n",
        "alias.total += 1\n",
        "Result().total++\n",
        "print(\"😀\"); x.total = 2\n",
        "x.editable = 2\n",
        "x.missing = 3\n",
        "m.Frozen.total = 4\n",
        "let mutable = Other()\n",
        "mutable.total = 5\n",
        "let dynamic: any = x\n",
        "dynamic.total = 6\n",
        "let changed = Result()\n",
        "changed = mutable\n",
        "changed.total = 7\n",
        "m.estimate().total = 8\n",
        "fn uncertain(arg: any) { m.choose(arg).total = 9 }\n",
        "fn overloaded(arg: any) { m.Selected(arg).total = 10 }\n",
        "use python as py\n",
        "let ext = py.import_module(\"records\")\n",
        "ext.Frozen().total = 11\n",
        "fn shadowed(m: any) { m.Frozen().total = 12 }\n",
    );
    for suffix in ["py", "pyi"] {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join(format!("records.{suffix}")), module).unwrap();
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let uri = c.open(&root.path().join("main.u"), source);
        c.sync(&uri);
        assert!(python_warnings(&c, &uri).is_empty());
        assert_eq!(c.inspect("records")["errors"], json!([]));
        // Selective imports have independent inspection permissions.
        assert_eq!(python_warnings(&c, &uri).len(), 3);
        for name in ["records.Frozen", "records.Mutable"] {
            assert_eq!(c.inspect(name)["errors"], json!([]));
        }
        let issues = python_warnings(&c, &uri);
        assert_eq!(issues.len(), 4, "{suffix}: {:?}", c.diagnostics(&uri));
        for (issue, expected) in issues.iter().zip([
            range(3, 2, 7),
            range(5, 6, 11),
            range(6, 9, 14),
            range(7, 15, 20),
        ]) {
            assert_eq!(issue["code"], "python.readonly-field", "{issue}");
            assert_eq!(issue["severity"], 2);
            assert_eq!(issue["range"], expected, "{issue}");
            assert_eq!(fixes(&mut c, &uri, issue), json!([]));
        }
        let hover = c.call("textDocument/hover", at(&uri, 3, 3));
        let label = hover["contents"]["value"].as_str().unwrap();
        assert!(
            label.contains("total: int") && label.contains("read-only"),
            "{hover}"
        );
        let writable = c.call("textDocument/hover", at(&uri, 8, 3));
        assert!(
            !writable["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("read-only")
        );
        let mut params = at(&uri, 3, 2);
        params["range"] = range(3, 2, 7);
        assert_eq!(
            c.call("textDocument/semanticTokens/range", params)["data"],
            json!([3, 2, 5, 9, 4])
        );
        let choices = c.call("textDocument/completion", at(&uri, 3, 2));
        let field = choices["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == "total")
            .unwrap();
        assert!(field["detail"].as_str().unwrap().contains("read-only"));
        let resolved = c.call("completionItem/resolve", field.clone());
        assert!(
            resolved["documentation"]["value"]
                .as_str()
                .unwrap()
                .contains("read-only")
        );
        c.change(&uri, &format!("{source}x."), 2);
        c.sync(&uri);
        assert!(python_warnings(&c, &uri).is_empty());
        c.change(&uri, source, 3);
        for (settings, count) in [
            (json!({"pythonDiagnostics":false}), 0),
            (json!({"pythonDiagnostics":true}), 4),
            (json!({"workspaceTrusted":false}), 0),
        ] {
            c.notify(
                "workspace/didChangeConfiguration",
                json!({"settings":settings}),
            );
            c.sync(&uri);
            assert_eq!(python_warnings(&c, &uri).len(), count);
        }
        c.finish();
    }
}

#[test]
fn dataclass_signatures_snippets_and_frozen_fields() {
    use super::flow::{includes, spot};

    let module = r#"
from dataclasses import dataclass as record, field as col, KW_ONLY
from typing import ClassVar
@record(frozen=True, slots=True)
class Batch:
    name: str
    count: int = 1
    tags: list[str] = col(default_factory=list)
    _: KW_ONLY
    split: str
    label: str = col(default="", init=False)
    version: ClassVar[int] = 1
@record(kw_only=True)
class Mutable:
    name: str
"#;
    let source = concat!(
        "use batches as b\n",
        "let data = b.Batch(\"a\", split: \"train\")\n",
        "data.name = \"b\"\n",
        "data.tags[0] = \"v\"\n",
        "data.label = \"test\"\n",
        "data.tags[0].upper()\n",
        "b.Batch(\"missing\")\n",
        "b.Batch(\"a\", 1, [], \"train\")\n",
        "b.Batch.version = 2\n",
        "let open = b.Mutable(name: \"x\")\n",
        "open.name = \"new\"\n",
        "b.Batch\n",
    );
    for suffix in ["pyi", "py"] {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join(format!("batches.{suffix}")), module).unwrap();
        let mut c = Client::with_capabilities(
            root.path(),
            json!({"workspaceTrusted":true}),
            json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
        );
        let uri = c.open(&root.path().join("main.u"), source);
        assert_eq!(c.inspect("batches")["errors"], json!([]));
        let signature = c.call(
            "textDocument/signatureHelp",
            spot(&uri, source, "split: §\"train\""),
        );
        let params = signature["signatures"][0]["parameters"].as_array().unwrap();
        assert_eq!(params.len(), 4, "{suffix}: {signature}");
        for (param, expected) in params.iter().zip(["name:", "count:", "tags:", "split:"]) {
            assert!(
                param["label"].as_str().unwrap().starts_with(expected),
                "{signature}"
            );
        }
        assert_eq!(signature["activeParameter"], 3, "{signature}");
        let rendered = signature["signatures"][0]["label"].as_str().unwrap();
        assert!(rendered.contains("*, split:"), "{signature}");
        let choices = c.call("textDocument/completion", spot(&uri, source, "b.Bat§ch\n"));
        let constructor = choices["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == "Batch")
            .unwrap();
        assert_eq!(
            constructor["insertText"], "Batch(${1:name}, split: ${2:split})$0",
            "{constructor}"
        );
        includes(&mut c, &uri, source, "data.tags[0].§upper", "toUppercase");
        let info = c.call("textDocument/hover", spot(&uri, source, "data.na§me"));
        assert!(
            info["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("read-only"),
            "{suffix}: {info}"
        );
        let issues = python_warnings(&c, &uri);
        assert_eq!(issues.len(), 4, "{suffix}: {:?}", c.diagnostics(&uri));
        for (issue, (line, code)) in issues.iter().zip([
            (2, "readonly-field"),
            (4, "readonly-field"),
            (6, "missing-argument"),
            (7, "keyword-only"),
        ]) {
            assert_eq!(issue["range"]["start"]["line"], line, "{issues:?}");
            assert_eq!(issue["code"], format!("python.{code}"), "{issues:?}");
        }
        assert_eq!(
            fixes(&mut c, &uri, &issues[3])[0]["edit"]["changes"][&uri][0]["newText"],
            "split: "
        );
        c.finish();
    }
}

#[test]
fn precise_python_warnings_fixes_and_stale_diagnostics() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("trainer.py"), MODULE).unwrap();
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let source = concat!(
        "use trainer as m\n",
        "m.train(\"😀\", coutn: 2)\n",
        "m.train(text: \"A\")\n",
        "m.train(\"A\", 2)\n",
        "m.pair(1, a: 2)\n",
        "m.required()\n",
        "m.pair(1, 2, 3)\n",
        "m.ambiguous(coxt: 1)\n",
        "m.ordered(right: 2, left: 1)\n"
    );
    let uri = c.open(&temp.path().join("main.u"), source);
    c.sync(&uri);
    assert!(python_warnings(&c, &uri).is_empty());
    assert_eq!(c.inspect("trainer")["errors"], json!([]));
    let warnings = python_warnings(&c, &uri);
    assert_eq!(warnings.len(), 8, "{:?}", c.diagnostics(&uri));
    for (i, (code, start, end)) in [
        ("unknown-keyword", 14, 19),
        ("positional-only", 8, 12),
        ("keyword-only", 13, 14),
        ("duplicate-argument", 10, 11),
        ("missing-argument", 2, 10),
        ("extra-positional", 13, 14),
        ("unknown-keyword", 12, 16),
        ("positional-only", 10, 15),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(warnings[i]["code"], format!("python.{code}"));
        assert_eq!(warnings[i]["severity"], 2);
        assert_eq!(warnings[i]["range"], range(i as u32 + 1, start, end));
    }
    assert!(warnings[4]["message"].as_str().unwrap().contains("value"));
    for (i, (span, text)) in [
        (range(1, 14, 19), "count"),
        (range(2, 8, 14), ""),
        (range(3, 13, 13), "count: "),
    ]
    .into_iter()
    .enumerate()
    {
        let action = fixes(&mut c, &uri, &warnings[i]);
        assert_eq!(action[0]["kind"], "quickfix");
        assert_eq!(
            action[0]["edit"]["changes"][&uri],
            json!([{"range":span,"newText":text}])
        );
    }
    // Neither guessing among equally close names nor dropping an out-of-order
    // positional label preserves meaning.
    for warning in &warnings[3..] {
        assert_eq!(fixes(&mut c, &uri, warning), json!([]));
    }
    c.change(&uri, "use trainer as m\nm.train(\"😀\", count: 2)\n", 2);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty());
    assert_eq!(fixes(&mut c, &uri, &warnings[0]), json!([]));
    c.change(&uri, "use trainer as m\nm.train(\"😀\", coutn: ", 3);
    c.sync(&uri);
    assert!(python_warnings(&c, &uri).is_empty());
    c.finish();
}

#[test]
fn literal_spreads_are_checked_without_edits_inside_containers() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("trainer.py"), MODULE).unwrap();
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let source = concat!(
        "use trainer as m\n",
        "m.pair(...(1, 2, 3))\n",
        "m.train(...:{\"text\": \"a\"})\n",
        "m.required(...:{\"vaue\": 2})\n",
        "m.pair(...[1], a: 2)\n",
        "m.ordered(...[1, 2])\n",
        "m.required(...:{\"value\": 2})\n",
        "let options = {\"value\": 1}\nm.required(...:options)\n",
    );
    let uri = c.open(&root.path().join("spreads.u"), source);
    assert_eq!(c.inspect("trainer")["errors"], json!([]));
    let warnings = python_warnings(&c, &uri);
    assert_eq!(warnings.len(), 4, "{:?}", c.diagnostics(&uri));
    for (problem, kind) in warnings.iter().zip([
        "extra-positional",
        "positional-only",
        "unknown-keyword",
        "duplicate-argument",
    ]) {
        assert_eq!(problem["code"], format!("python.{kind}"), "{problem}");
        assert!(fixes(&mut c, &uri, problem).as_array().unwrap().is_empty());
    }
    c.finish();
}

#[test]
fn variadics_bound_methods_and_trust_changes() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("trainer.py"), MODULE).unwrap();
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let source = concat!(
        "use trainer as m\n",
        "let r = m.Runner(3)\n",
        "r.step(1, scale: 2)\n",
        "m.Runner.step(r, 1, scale: 2)\n",
        "m.Runner.static(1)\n",
        "m.Runner.create(2)\n",
        "m.many(1, 2, 3, 4, mode: 5, first: 0, extra: 6)\n",
        "m.train(42)\n", // Python annotations need not be enforced.
        "m.choose(1, 2)\n",
        "m.train(\"a\")\n",
        "r.step(1, scael: 2)\n",
        "m.Runner.step(r)\n",
        "m.many(mode: 1, first: 0)\n",
        "m.Runner()\n",
    );
    let uri = c.open(&temp.path().join("main.u"), source);
    assert_eq!(c.inspect("trainer")["errors"], json!([]));
    let warnings = python_warnings(&c, &uri);
    let lines = warnings
        .iter()
        .map(|p| p["range"]["start"]["line"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(lines, [10, 11, 12, 13], "{warnings:?}");
    assert_eq!(warnings[0]["code"], "python.unknown-keyword");
    assert!(
        warnings[1..]
            .iter()
            .all(|p| p["code"] == "python.missing-argument")
    );
    assert!(warnings[2]["message"].as_str().unwrap().contains("first"));
    for (settings, count) in [
        (json!({"u":{"python":{"diagnostics":false}}}), 0),
        (json!({"pythonDiagnostics":true}), 4),
        (json!({"workspaceTrusted":false}), 0),
    ] {
        c.notify(
            "workspace/didChangeConfiguration",
            json!({"settings":settings}),
        );
        c.sync(&uri);
        assert_eq!(python_warnings(&c, &uri).len(), count);
    }
    c.finish();
}

#[test]
fn uncertainty_and_nested_keyword_ownership() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("trainer.py"),
        format!(
            r#"{MODULE}
def opaque(*args, **kwargs):
    """opaque(strict, /)"""
opaque.__signature__ = "unavailable"
"#
        ),
    )
    .unwrap();
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let source = concat!(
        "use trainer as m\n",
        "m.opaque(arbitrary: 1)\n", // A docstring is not a binding contract.
        "m.choose(unknown: 1)\n",   // No single, reliable overload.
        "m.train(\"A\", count: 1, count: 2)\n", // Already a compiler error.
        "m.train(count: 1, \"A\")\n", // Likewise.
        "m.train(m.train(\"A\", count: 2), couunt: 1)\n",
        "m.train(\"A\", count: 2, couunt: 1)\n",
    );
    let uri = c.open(&temp.path().join("main.u"), source);
    assert_eq!(c.inspect("trainer")["errors"], json!([]));
    let problems = c.diagnostics(&uri);
    let warnings = python_warnings(&c, &uri);
    assert_eq!(warnings.len(), 2, "{problems:?}");
    for line in [3, 4] {
        assert_eq!(
            problems
                .iter()
                .filter(|p| p["range"]["start"]["line"] == line)
                .count(),
            1,
            "{problems:?}"
        );
    }
    assert_eq!(warnings[0]["range"]["start"]["line"], 5);
    assert_eq!(
        fixes(&mut c, &uri, &warnings[0])[0]["edit"]["changes"][&uri][0]["newText"],
        "count"
    );
    // The keyword in the inner call belongs to a different argument list.
    // In the final call the same replacement would introduce a duplicate.
    assert_eq!(warnings[1]["range"]["start"]["line"], 6);
    assert_eq!(fixes(&mut c, &uri, &warnings[1]), json!([]));
    c.finish();
}
