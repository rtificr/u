//! Real subprocess and watcher tests, with import side effects as a counter.
use super::*;

fn status(c: &mut Client, uri: &str) -> Value {
    c.call("u/pythonStatus", json!({"uri":uri}))
}

fn await_modules(c: &mut Client, uri: &str, modules: &[&str]) {
    let start = Instant::now();
    loop {
        let state = status(c, uri);
        if state["loaded"] == json!(modules) && state["pending"] == json!([]) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "Expected {modules:?} in {uri}, got {state}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn watched(c: &mut Client, path: &Path, kind: i32) {
    c.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri":file(path),"type":kind}]}),
    );
}

fn write_module(path: &Path, name: &str) {
    fs::write(
        path,
        format!(
            "with open('runs', 'a') as log: log.write('{name}\\n')\ndef {name}() -> int: return 1\n"
        ),
    )
    .unwrap();
}

fn named_inspection(c: &mut Client, uri: &str, name: &str, live: bool) -> Value {
    c.call(
        "workspace/executeCommand",
        json!({"command":"u.python.inspect","arguments":[name,{"uri":uri,"live":live}]}),
    )
}

#[test]
fn declarations_resolve_aliases_overloads_fields_and_partial_implementations_without_imports() {
    use super::flow::{includes, spot};
    let temp = tempfile::tempdir().unwrap();
    let stub = temp.path().join("sample.pyi");
    let pyi = r#"from typing import overload, TypeAlias
class Red:
    def red(self) -> int: ...
class Blue:
    def blue(self) -> int: ...
Color: TypeAlias = Red
type Batch[T] = list[T]
class Base:
    @property
    def sample(self) -> Color: ...
class Bin[T](Base):
    def __init__(self, item: T, /, *, count: int = ...) -> None: ...
    def pop(self) -> T: ...
    @staticmethod
    def parse(value: str) -> Blue: ...
    @classmethod
    def create(cls, token: int) -> Red: ...
@overload
def choose(x: str, /) -> Red: ...
@overload
def choose(x: int, /, *, base: int = ...) -> Blue: ...
def batch(*, name: str = open("default-called", "w")) -> Batch[Color]: ...
"#;
    fs::write(&stub, pyi).unwrap();
    fs::write(
        temp.path().join("sample.py"),
        r#"with open('runs','a') as log: log.write('live')
class Bin:
    def fallback(self) -> str: return 'source'
def choose(*args, **kwargs): pass
globals()['computed'] = 1
"#,
    )
    .unwrap();
    let source = concat!(
        "use sample as api\n",
        "let box = api.Bin(api.Blue(), count: 2)\n",
        "box.pop().blue()\n",
        "box.sample.red()\n",
        "box.fallback().len()\n",
        "api.Bin.parse(\"x\").blue()\n",
        "api.Bin.create(1).red()\n",
        "api.choose(\"str\").red()\n",
        "api.choose(12, base: 4).blue()\n",
        "api.batch()[0].red()\n",
    );
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&temp.path().join("main.u"), source);
    assert_eq!(status(&mut c, &uri)["available"], json!(["sample"]));
    assert_eq!(
        named_inspection(&mut c, &uri, "sample", false)["errors"],
        json!([])
    );
    assert_eq!(status(&mut c, &uri)["declarations"], json!(["sample"]));
    for (marker, name) in [
        ("box.pop().§blue", "blue"),
        ("box.sample.§red", "red"),
        ("box.fallback().§len", "len"),
        ("parse(\"x\").§blue", "blue"),
        ("create(1).§red", "red"),
        ("choose(\"str\").§red", "red"),
        ("base: 4).§blue", "blue"),
        ("batch()[0].§red", "red"),
    ] {
        includes(&mut c, &uri, source, marker, name);
    }
    let shape = c.call("textDocument/signatureHelp", spot(&uri, source, "base: §4"));
    assert_eq!(shape["signatures"].as_array().unwrap().len(), 2);
    assert_eq!(shape["activeParameter"], 1, "{shape}");
    assert_eq!(shape["activeSignature"], 1, "{shape}");
    let shape = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "count: §2"),
    );
    assert_eq!(shape["activeParameter"], 1, "{shape}");
    assert!(
        shape["signatures"][0]["label"]
            .as_str()
            .unwrap()
            .contains("item: T, /, *, count: int")
    );
    let definition = c.call("textDocument/definition", spot(&uri, source, "box.sam§ple"));
    assert_eq!(definition[0]["uri"], file(&stub), "{definition}");
    assert_eq!(definition[0]["range"]["start"]["line"], 9);
    let surface = spot(&uri, source, "api.§batch");
    assert!(!labels(&c.call("textDocument/completion", surface.clone())).contains(&"computed"));
    assert!(!temp.path().join("runs").exists());
    assert!(!temp.path().join("default-called").exists());
    assert_eq!(
        named_inspection(&mut c, &uri, "sample", true)["errors"],
        json!([])
    );
    assert_eq!(status(&mut c, &uri)["declarations"], json!([]));
    assert!(labels(&c.call("textDocument/completion", surface.clone())).contains(&"computed"));
    includes(&mut c, &uri, source, "batch()[0].§red", "red");
    assert_eq!(
        named_inspection(&mut c, &uri, "sample", false)["errors"],
        json!([])
    );
    assert!(!labels(&c.call("textDocument/completion", surface)).contains(&"computed"));
    assert_eq!(
        fs::read_to_string(temp.path().join("runs")).unwrap(),
        "live"
    );
    assert!(!temp.path().join("default-called").exists());
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn typed_imports_keep_aliases_grouped_paths_and_qualified_receivers_distinct() {
    use super::flow::{includes, spot};
    let root = tempfile::tempdir().unwrap();
    let pkg = root.path().join("signals-stubs");
    fs::create_dir(&pkg).unwrap();
    let parent = pkg.join("__init__.pyi");
    let child = pkg.join("records.pyi");
    fs::write(
        &parent,
        "from . import records as records\nclass Row:\n    def top(self) -> int: ...\n",
    )
    .unwrap();
    fs::write(
        &child,
        concat!(
            "class Row:\n",
            "    def read(self, *, scale: float = ...) -> Row: ...\n",
            "class Other:\n",
            "    def flag(self) -> bool: ...\n",
        ),
    )
    .unwrap();
    let source = concat!(
        "use signals as lab\n",
        "use signals.records as rec\n",
        "use signals.records.{Row as Record, Other}\n",
        "class Row { fn local() -> int: 0 }\n",
        "fn outer(x: lab.Row) -> lab.Row { x.top()\n x }\n",
        "fn inner(y: lab.records.Row) -> lab.records.Row: y.read(scale: 2.0)\n",
        "fn grouped(z: Record) -> rec.Row: z.read()\n",
        "fn direct(t: Other) -> bool: t.flag()\n",
        "let result = grouped(Record())\n",
        "result.read()\n",
        "inner(rec.Row()).read()\n",
        "let rows: [lab.records.Row] = [rec.Row()]\n",
        "rows[0].read()\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("main.u"), source);
    let at = |marker| spot(&uri, source, marker);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, ty) in [
        ("§x.top", "lab.Row"),
        ("§y.read", "lab.records.Row"),
        ("§z.read", "Record"),
    ] {
        let hover = c.call("textDocument/hover", at(marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(ty)),
            "{marker}: {hover}"
        );
    }
    // Qualified foreign names must never resolve to the local Row class.
    let before = c.call("textDocument/completion", at("x.§top"));
    assert!(!labels(&before).contains(&"local"), "{before}");
    let inspected = c.call(
        "workspace/executeCommand",
        json!({"command":"u.python.inspect","arguments":[{"uri":uri}]}),
    );
    assert_eq!(inspected["errors"], json!([]), "{inspected}");
    for (marker, member) in [
        ("x.§top", "top"),
        ("y.§read", "read"),
        ("z.§read", "read"),
        ("t.§flag", "flag"),
        ("result.§read", "read"),
        ("inner(rec.Row()).§read", "read"),
        ("rows[0].§read", "read"),
    ] {
        includes(&mut c, &uri, source, marker, member);
    }
    for (marker, path) in [
        ("§x.top", &parent),
        ("§y.read", &child),
        ("§z.read", &child),
        ("§t.flag", &child),
        ("§result.read", &child),
    ] {
        let target = c.call("textDocument/typeDefinition", at(marker));
        assert_eq!(target[0]["uri"], file(path), "{marker}: {target}");
    }
    let def = c.call("textDocument/definition", at("y: lab.records.R§ow"));
    assert_eq!(def[0]["uri"], file(&child), "{def}");
    let sig = c.call("textDocument/signatureHelp", at("scale: §2.0"));
    assert!(
        sig["signatures"][0]["label"]
            .as_str()
            .is_some_and(|s| s.contains("scale: float")),
        "{sig}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn declarations_track_py_typed_and_stub_packages_without_automatic_execution_in_manual_mode() {
    use super::flow::includes;
    let temp = tempfile::tempdir().unwrap();
    let pkg = temp.path().join("adapter");
    let typings = temp.path().join("adapter-stubs");
    fs::create_dir(&pkg).unwrap();
    fs::create_dir(&typings).unwrap();
    let marker = pkg.join("py.typed");
    fs::write(&marker, "").unwrap();
    let stub = typings.join("__init__.pyi");
    write_module(&pkg.join("__init__.py"), "inline");
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let source = "use adapter\nadapter.inline()\n";
    let uri = c.open(&temp.path().join("main.u"), source);
    assert_eq!(c.inspect("adapter")["errors"], json!([]));
    assert_eq!(status(&mut c, &uri)["declarations"], json!(["adapter"]));
    includes(&mut c, &uri, source, "adapter.§inline", "inline");
    fs::write(&stub, "def additional() -> str: ...\n").unwrap();
    watched(&mut c, &stub, 1);
    assert_eq!(status(&mut c, &uri)["available"], json!(["adapter"]));
    assert_eq!(c.inspect("adapter")["errors"], json!([]));
    includes(&mut c, &uri, source, "adapter.§inline", "additional");
    fs::remove_file(&stub).unwrap();
    watched(&mut c, &stub, 3);
    assert_eq!(status(&mut c, &uri)["declarations"], json!([]));
    assert_eq!(c.inspect("adapter")["errors"], json!([]));
    fs::remove_file(&marker).unwrap();
    watched(&mut c, &marker, 3);
    assert_eq!(status(&mut c, &uri)["available"], json!(["adapter"]));
    assert!(!temp.path().join("runs").exists());
    assert_eq!(c.inspect("adapter")["errors"], json!([]));
    assert_eq!(status(&mut c, &uri)["declarations"], json!([]));
    assert_eq!(
        fs::read_to_string(temp.path().join("runs")).unwrap(),
        "inline\n"
    );
    c.finish();
}

#[test]
fn declarations_recover_a_stub_only_module_and_reject_invalid_fallback_imports() {
    use super::flow::includes;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("metadata.pyi");
    fs::write(&path, "def only() -> int: ...\n").unwrap();
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    );
    let source = "use metadata\nmetadata.only()\n";
    let uri = c.open(&temp.path().join("main.u"), source);
    await_modules(&mut c, &uri, &["metadata"]);
    let failed = named_inspection(&mut c, &uri, "metadata", true);
    assert!(!failed["errors"].as_array().unwrap().is_empty());
    assert_eq!(status(&mut c, &uri)["declarations"], json!(["metadata"]));
    includes(&mut c, &uri, source, "metadata.§only", "only");
    write_module(&path.with_extension("py"), "unsafe_import");
    fs::write(&path, "def syntax_error(\n").unwrap();
    watched(&mut c, &path, 2);
    let start = Instant::now();
    while status(&mut c, &uri)["failed"] != json!(["metadata"]) {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!temp.path().join("runs").exists());
    fs::write(&path, "def updated() -> int: ...\n").unwrap();
    watched(&mut c, &path, 2);
    await_modules(&mut c, &uri, &["metadata"]);
    includes(&mut c, &uri, source, "metadata.§only", "updated");
    assert!(!temp.path().join("runs").exists());
    c.finish();
}

#[test]
fn declarations_reexport_relative_types_and_watch_sibling_sources() {
    use super::flow::{includes, spot};
    let temp = tempfile::tempdir().unwrap();
    let package = temp.path().join("model");
    fs::create_dir(&package).unwrap();
    fs::write(
        package.join("__init__.pyi"),
        concat!(
            "from .rows import Row as Row, Hidden, Later as Later\n",
            "def make() -> Hidden: ...\n",
        ),
    )
    .unwrap();
    fs::write(
        package.join("__init__.py"),
        "raise RuntimeError('must not execute')\n",
    )
    .unwrap();
    let rows = package.join("rows.py");
    let classes = concat!(
        "raise RuntimeError('must not execute sibling')\n",
        "class Hidden:\n    def text(self) -> str: return 'x'\n",
        "class Row:\n    def __init__(self, data: Hidden): self.data = data\n",
    );
    fs::write(&rows, classes).unwrap();
    let source =
        "use model\nlet row = model.Row(model.make())\nrow.data.text()\nmodel.make().text()\n";
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    );
    let uri = c.open(&temp.path().join("main.u"), source);
    await_modules(&mut c, &uri, &["model"]);
    includes(&mut c, &uri, source, "row.data.§text()", "text");
    includes(&mut c, &uri, source, "model.make().§text()", "text");
    let def = c.call("textDocument/definition", spot(&uri, source, "row.da§ta"));
    assert_eq!(def[0]["uri"], file(&rows), "{def}");
    assert_eq!(def[0]["range"]["start"]["line"], 4);
    let site = spot(&uri, source, "model.§Row");
    let names = c.call("textDocument/completion", site.clone());
    assert!(!labels(&names).contains(&"Hidden"));
    assert!(!labels(&names).contains(&"Later"));
    fs::write(&rows, format!("{classes}class Later: ...\n")).unwrap();
    watched(&mut c, &rows, 2);
    await_modules(&mut c, &uri, &["model"]);
    let names = c.call("textDocument/completion", site);
    assert!(labels(&names).contains(&"Later"), "{names}");
    c.finish();
}

#[test]
fn declarations_follow_only_referenced_typed_modules_and_never_shadow_u_interfaces() {
    use super::flow::includes;
    let temp = tempfile::tempdir().unwrap();
    let package = temp.path().join("metrics");
    fs::create_dir(&package).unwrap();
    fs::write(
        package.join("__init__.pyi"),
        "from . import nested as nested, unrelated as unrelated\n",
    )
    .unwrap();
    fs::write(package.join("nested.pyi"), "def score() -> str: ...\n").unwrap();
    fs::write(package.join("unrelated.pyi"), "broken !\n").unwrap();
    fs::write(
        temp.path().join("chosen.ui"),
        "module chosen\nfn contract() -> int\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("chosen.pyi"),
        "def ignored() -> int: ...\n",
    )
    .unwrap();
    // Python's own parser module must never be shadowed by workspace code
    // in declaration mode. Even the package initializer must stay dormant.
    write_module(&temp.path().join("ast.py"), "shadowed");
    write_module(&package.join("__init__.py"), "imported");
    let source = "use metrics\nuse chosen\nmetrics.nested.score().len()\nchosen.contract()\n";
    let path = temp.path().join("main.u");
    let mut untrusted = Client::start(temp.path(), json!({"pythonAutoInspect":true}));
    let uri = untrusted.open(&path, source);
    assert_eq!(status(&mut untrusted, &uri)["loaded"], json!([]));
    assert_eq!(status(&mut untrusted, &uri)["interpreter"], Value::Null);
    includes(&mut untrusted, &uri, source, "chosen.§contract", "contract");
    untrusted.finish();
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&path, source);
    assert_eq!(status(&mut c, &uri)["available"], json!(["metrics"]));
    let reply = c.call(
        "workspace/executeCommand",
        json!({"command":"u.python.inspect","arguments":[{"uri":uri}]}),
    );
    assert_eq!(reply["errors"], json!([]));
    assert_eq!(reply["inspected"], json!(["metrics", "metrics.nested"]));
    assert_eq!(status(&mut c, &uri)["declarations"], reply["inspected"]);
    includes(&mut c, &uri, source, "score().§len", "len");
    assert!(!temp.path().join("runs").exists());
    c.finish();
}

#[test]
fn declarations_survive_cancelled_live_overlays_and_do_not_join_executable_jobs() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("slow.pyi"), "def score() -> int: ...\n").unwrap();
    fs::write(
        temp.path().join("slow.py"),
        concat!(
            "from pathlib import Path\nimport time\n",
            "Path('started').write_text('started')\n",
            "time.sleep(8)\nPath('finished').write_text('finished')\n"
        ),
    )
    .unwrap();
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&temp.path().join("main.u"), "use slow\nslow.score()\n");
    assert_eq!(c.inspect("slow")["errors"], json!([]));
    let live = c.begin(
        "workspace/executeCommand",
        json!({"command":"u.python.inspect","arguments":["slow",{"uri":uri,"live":true}]}),
    );
    let start = Instant::now();
    while !temp.path().join("started").exists() {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(15));
    }
    let ordinary = named_inspection(&mut c, &uri, "slow", false);
    assert!(
        ordinary["errors"][0]
            .as_str()
            .is_some_and(|s| s.contains("mode is active")),
        "{ordinary}"
    );
    c.notify("$/cancelRequest", json!({"id":live}));
    assert_eq!(c.read(live)["error"]["code"], -32800);
    assert_eq!(status(&mut c, &uri)["declarations"], json!(["slow"]));
    assert_eq!(c.inspect("slow")["errors"], json!([]));
    assert!(!temp.path().join("finished").exists());
    c.finish();
}

#[test]
fn watched_modules_refresh_once_and_only_for_affected_environments() {
    let temp = tempfile::tempdir().unwrap();
    let other = temp.path().join("other");
    fs::create_dir(&other).unwrap();
    let module = temp.path().join("adapter.py");
    write_module(&module, "first");
    write_module(&other.join("adapter.py"), "elsewhere");
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    );
    let uri = c.open(
        &temp.path().join("main.u"),
        "use adapter\nadapter.first()\n",
    );
    let same = c.open(&temp.path().join("second.u"), "use adapter as a\n");
    let different = c.open(&other.join("main.u"), "use adapter\n");
    await_modules(&mut c, &uri, &["adapter"]);
    await_modules(&mut c, &same, &["adapter"]);
    await_modules(&mut c, &different, &["adapter"]);
    let runs = temp.path().join("runs");
    assert_eq!(fs::read_to_string(&runs).unwrap(), "first\n");
    let state = status(&mut c, &uri);
    assert!(state["interpreter"].is_string());
    assert_eq!(state["automatic"], true);
    assert_eq!(state["failed"], json!([]));
    assert_eq!(state["available"], json!([]));
    assert!(
        c.notifications
            .iter()
            .any(|n| n["method"] == "u/pythonStatusChanged")
    );

    // Neither an unrelated file change nor an incomplete expression should
    // start another interpreter. Scheduling and display settings preserve hits.
    for v in 2..6 {
        c.change(&uri, "use adapter\nadapter.", v);
    }
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{
            "pythonInspectionTimeout":30, "callSnippets":false, "pythonDiagnostics":false
        }}),
    );
    watched(&mut c, &temp.path().join("other_module.py"), 1);
    let items = c.call("textDocument/completion", at(&uri, 1, 8));
    assert!(labels(&items).contains(&"first"));
    assert_eq!(items["isIncomplete"], false);
    write_module(&module, "second_name");
    let change = json!({"uri":file(&module),"type":2});
    c.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[change,change]}),
    );
    await_modules(&mut c, &uri, &["adapter"]);
    let items = c.call("textDocument/completion", at(&uri, 1, 8));
    assert!(labels(&items).contains(&"second_name"));
    assert!(!labels(&items).contains(&"first"));
    assert_eq!(fs::read_to_string(&runs).unwrap(), "first\nsecond_name\n");
    assert_eq!(
        fs::read_to_string(other.join("runs")).unwrap(),
        "elsewhere\n"
    );
    c.finish();
}

#[test]
fn manual_inspection_invalidates_stubs_without_implicit_reexecution() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sample.py");
    write_module(&path, "first");
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&temp.path().join("a.u"), "use sample\nsample.first()\n");
    assert_eq!(status(&mut c, &uri)["available"], json!(["sample"]));
    let inspect = json!({"command":"u.python.inspect","arguments":[{"uri":uri}]});
    assert_eq!(
        c.call("workspace/executeCommand", inspect.clone())["inspected"],
        json!(["sample"])
    );
    let virtual_uri = c
        .notifications
        .iter()
        .rev()
        .find(|n| n["method"] == "u/virtualDocumentChanged")
        .unwrap()["params"]["uri"]
        .clone();
    assert!(
        c.call("u/virtualDocument", json!({"uri":virtual_uri}))
            .as_str()
            .unwrap()
            .contains("def first(")
    );
    let stub = path.with_extension("pyi");
    fs::write(&stub, "def first() -> int: ...\n").unwrap();
    watched(&mut c, &stub, 1);
    let state = status(&mut c, &uri);
    assert_eq!(state["available"], json!(["sample"]));
    assert_eq!(state["pending"], json!([]));
    assert_eq!(state["loaded"], json!([]));
    assert!(
        c.call("u/virtualDocument", json!({"uri":virtual_uri}))
            .is_null()
    );
    assert_eq!(
        fs::read_to_string(temp.path().join("runs")).unwrap(),
        "first\n"
    );

    fs::remove_file(&stub).unwrap();
    write_module(&path, "updated");
    watched(&mut c, &stub, 3);
    assert_eq!(
        c.call("workspace/executeCommand", inspect.clone())["errors"],
        json!([])
    );
    assert!(
        c.call("u/virtualDocument", json!({"uri":virtual_uri}))
            .as_str()
            .unwrap()
            .contains("def updated(")
    );
    fs::write(&path, "raise ValueError('broken refresh')\n").unwrap();
    let failed = c.call("workspace/executeCommand", inspect);
    assert!(
        failed["errors"][0]
            .as_str()
            .unwrap()
            .contains("broken refresh")
    );
    assert_eq!(status(&mut c, &uri)["failed"], json!(["sample"]));
    assert!(
        c.call("u/virtualDocument", json!({"uri":virtual_uri}))
            .is_null()
    );
    write_module(&path, "fixed");
    watched(&mut c, &path, 2);
    assert_eq!(status(&mut c, &uri)["available"], json!(["sample"]));
    c.finish();
    assert_eq!(
        fs::read_to_string(temp.path().join("runs")).unwrap(),
        "first\nupdated\n"
    );
}

#[test]
fn source_change_replaces_an_inflight_import_and_close_retires_it() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("slow.py");
    fs::write(
        &path,
        "import time\nopen('started','w').close()\ntime.sleep(20)\n",
    )
    .unwrap();
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    );
    let uri = c.open(&temp.path().join("a.u"), "use slow\nslow.ready()\n");
    let start = Instant::now();
    while !temp.path().join("started").exists() {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(status(&mut c, &uri)["pending"], json!(["slow"]));
    let items = c.call("textDocument/completion", at(&uri, 1, 5));
    assert_eq!(items["isIncomplete"], true);
    write_module(&path, "ready");
    watched(&mut c, &path, 2);
    await_modules(&mut c, &uri, &["slow"]);
    assert!(labels(&c.call("textDocument/completion", at(&uri, 1, 5))).contains(&"ready"));
    c.notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}));
    watched(&mut c, &path, 2);
    assert_eq!(status(&mut c, &uri)["loaded"], json!([]));
    c.finish();
    assert_eq!(
        fs::read_to_string(temp.path().join("runs")).unwrap(),
        "ready\n"
    );
}

#[test]
fn removed_folder_and_nonfile_uris_never_fall_back_to_the_working_directory() {
    let temp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    write_module(&temp.path().join("hidden.py"), "never");
    write_module(&other.path().join("hidden.py"), "never");
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    );
    let uri = c.open(&temp.path().join("main.u"), "let x = 2\n");
    let outside = c.open(&other.path().join("a.u"), "use hidden\n");
    assert!(status(&mut c, &outside)["interpreter"].is_null());
    for target in ["python://u/1/hidden.pyi", &outside] {
        let id = c.begin(
            "workspace/executeCommand",
            json!({"command":"u.python.inspect","arguments":["hidden",{"uri":target}]}),
        );
        assert_eq!(c.read(id)["error"]["code"], -32602);
    }
    c.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({"event":{"added":[],"removed":[{"uri":file(temp.path())}]}}),
    );
    c.change(&uri, "use hidden\n", 2);
    assert!(status(&mut c, &uri)["interpreter"].is_null());
    let id = c.begin(
        "workspace/executeCommand",
        json!({"command":"u.python.inspect","arguments":["hidden"]}),
    );
    assert_eq!(c.read(id)["error"]["code"], -32602);
    c.finish();
    assert!(!temp.path().join("runs").exists() && !other.path().join("runs").exists());
}

#[test]
fn blank_refresh_discovers_referenced_modules_only_in_the_requested_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let package = temp.path().join("workshop");
    fs::create_dir(&package).unwrap();
    fs::write(
        package.join("__init__.py"),
        "import time\ntime.sleep(0.1)\nfrom . import ops, spare\n",
    )
    .unwrap();
    fs::write(package.join("ops.py"), "def read() -> int: return 3\n").unwrap();
    fs::write(package.join("spare.py"), "def other() -> int: return 2\n").unwrap();
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(
        &temp.path().join("main.u"),
        "use workshop as w\nw.ops.read()\n",
    );
    c.open(
        &temp.path().join("sibling.u"),
        "use workshop as w\nw.spare.other()\n",
    );
    let command = json!({"command":"u.python.inspect","arguments":[{"uri":uri}]});
    let result = c.call("workspace/executeCommand", command.clone());
    assert_eq!(
        result,
        json!({"inspected":["workshop","workshop.ops"],"errors":[]})
    );
    assert_eq!(
        status(&mut c, &uri)["loaded"],
        json!(["workshop", "workshop.ops"])
    );
    assert!(labels(&c.call("textDocument/completion", at(&uri, 1, 6))).contains(&"read"));

    watched(&mut c, &package.join("__init__.py"), 2);
    let id = c.begin("workspace/executeCommand", command.clone());
    c.change(&uri, "use workshop as w\nw.spare.other()\n", 2);
    assert_eq!(c.read(id)["result"]["inspected"], json!(["workshop"]));
    assert_eq!(status(&mut c, &uri)["available"], json!(["workshop.spare"]));
    // An unversioned client change still replaces the source snapshot.
    watched(&mut c, &package.join("__init__.py"), 2);
    let id = c.begin("workspace/executeCommand", command);
    c.notify(
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri},
        "contentChanges":[{"text":"use workshop as w\nw.ops.read()\n"}]}),
    );
    assert_eq!(c.read(id)["result"]["inspected"], json!(["workshop"]));
    c.change(&uri, "use workshop as w\nw.spare.other()\n", 3);
    assert_eq!(c.inspect("workshop")["inspected"], json!(["workshop"]));
    assert_eq!(status(&mut c, &uri)["available"], json!(["workshop.spare"]));
    c.finish();
}

#[test]
fn malformed_command_and_repaired_import_do_not_trigger_refresh() {
    let temp = tempfile::tempdir().unwrap();
    write_module(
        &temp.path().join("private_module.py"),
        "private_implementation",
    );
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&temp.path().join("active.u"), "use private_module\n");
    for args in [
        json!([{"uri":42}]),
        json!(["private_module",{"uri":"untitled:local"}]),
        json!("private_module"),
    ] {
        let id = c.begin(
            "workspace/executeCommand",
            json!({"command":"u.python.inspect","arguments":args}),
        );
        assert_eq!(c.read(id)["error"]["code"], -32602);
    }
    c.change(&uri, "use private_module.", 2);
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"pythonAutoInspect":true}}),
    );
    assert_eq!(status(&mut c, &uri)["pending"], json!([]));
    assert_eq!(c.inspect("math")["errors"], json!([]));
    c.finish();
    assert!(!temp.path().join("runs").exists());
}

#[test]
fn coroutine_calls_preserve_the_awaited_annotation_without_exposing_its_members() {
    use super::flow::{includes, spot};
    let temp = tempfile::tempdir().unwrap();
    let package = temp.path().join("tasks");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"class Batch:
    def score(self) -> int: return 1
class Worker:
    async def read(self, index: int) -> Batch: return Batch()
    @property
    async def progress(self) -> str: return "ready"
def sync() -> Batch: return Batch()
async def fetch(index: int) -> Batch: return Batch()
async def relay(value): return value
"#,
    )
    .unwrap();
    let source = concat!(
        "use tasks\n",
        "use python as bridge\n",
        "let worker = tasks.Worker()\n",
        "let pending = tasks.fetch(1)\n",
        "let job = worker.read(3)\n",
        "let status = worker.progress\n",
        "let other = tasks.relay(tasks.sync())\n",
        "pending.score()\njob.score()\nother.score()\n",
        "tasks.sync().score()\n",
        "let wait = bridge.run_async\n",
        "let data = wait(job)\n",
        "data.score()\n",
        "bridge.run_async(awaitable: pending).score()\n",
        "bridge.run_async(status).upper()\n"
    );
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&temp.path().join("work.u"), source);
    for live in [false, true] {
        let inspection = named_inspection(&mut c, &uri, "tasks", live);
        assert_eq!(inspection["errors"], json!([]), "{inspection}");
        let declared = status(&mut c, &uri)["declarations"].clone();
        assert_eq!(declared, if live { json!([]) } else { json!(["tasks"]) });
        for (marker, expected) in [
            ("let pen§ding =", "pending: Coroutine<any, any, Batch>"),
            ("let j§ob =", "job: Coroutine<any, any, Batch>"),
            ("let oth§er =", "other: Coroutine<any, any, any>"),
            ("let stat§us =", "status: Coroutine<any, any, str>"),
            ("tasks.fe§tch(1)", "async def fetch("),
        ] {
            let hover = c.call("textDocument/hover", spot(&uri, source, marker));
            let shown = hover["contents"]["value"].as_str().unwrap_or_default();
            assert!(shown.contains(expected), "{marker} live={live}: {hover}");
        }
        let signature = c.call(
            "textDocument/signatureHelp",
            spot(&uri, source, "worker.read(§3)"),
        );
        let label = signature["signatures"][0]["label"].as_str().unwrap();
        assert!(
            label.contains("async def read(") && label.contains("Batch"),
            "{label}"
        );
        for marker in ["pending.§score", "job.§score", "other.§score"] {
            let list = c.call("textDocument/completion", spot(&uri, source, marker));
            assert!(!labels(&list).contains(&"score"), "{marker} {list}");
        }
        includes(&mut c, &uri, source, "tasks.sync().§score", "score");
        includes(&mut c, &uri, source, "data.§score", "score");
        includes(&mut c, &uri, source, "pending).§score", "score");
        includes(&mut c, &uri, source, "status).§upper", "toUppercase");
    }
    c.finish();
}

#[test]
fn subclass_adapters_retain_the_original_method_and_its_bound_signature() {
    use super::flow::{includes, spot};
    let temp = tempfile::tempdir().unwrap();
    let source = concat!(
        "use python as bridge\n",
        "use builtins\n",
        "class Feature { fn embed() -> int: 1 }\n",
        "fn evaluate(net: any, inputs: Feature, /, *, step: int = 1) -> Feature: inputs\n",
        "let Net = bridge.subclass(\"Net\", builtins.object, {",
        "\"forward\": bridge.as_function(evaluate), ",
        "\"other\": builtins.as_function(evaluate)})\n",
        "let network = Net()\n",
        "network.forward(Feature(), step: 3).embed()\n",
    );
    let mut c = Client::start(temp.path(), json!({}));
    let uri = c.open(&temp.path().join("adapted.u"), source);
    let methods = c.call(
        "textDocument/completion",
        spot(&uri, source, "network.§forward"),
    );
    assert!(labels(&methods).contains(&"forward"), "{methods}");
    assert!(!labels(&methods).contains(&"other"));
    includes(&mut c, &uri, source, "step: 3).§embed", "embed");
    let help = c.call("textDocument/signatureHelp", spot(&uri, source, "step: §3"));
    assert_eq!(help["activeParameter"], 1, "{help}");
    assert_eq!(
        help["signatures"][0]["parameters"],
        json!([{"label":"inputs: Feature"}, {"label":"step: int = 1"}]),
        "{help}"
    );
    let target = c.call(
        "textDocument/definition",
        spot(&uri, source, "network.for§ward"),
    );
    assert_eq!(target[0]["range"]["start"]["line"], 3, "{target}");
    c.finish();
}

#[test]
fn closed_u_wrappers_reuse_their_callers_cached_python_metadata() {
    use super::flow::{includes, spot};
    let temp = tempfile::tempdir().unwrap();
    let api = temp.path().join("api.pyi");
    let pyi = "class Row:\n    def read(self) -> int: ...\ndef make() -> Row: ...\n";
    fs::write(&api, pyi).unwrap();
    let path = temp.path().join("layer.u");
    let layer = concat!(
        "use api as a\n",
        "pub fn wrap(x: a.Row) -> a.Row: x\n",
        "pub fn make() -> a.Row: a.make()\n",
        "pub fn inferred(x: any) -> any: a.make()\n",
    );
    fs::write(&path, layer).unwrap();
    let source = concat!(
        "use layer\nuse api\n",
        "let plain = api.make()\n",
        "let wrapped = layer.wrap(plain)\nwrapped.read()\n",
        "let made = layer.make()\nmade.read()\n",
        "let inferred = layer.inferred(plain)\ninferred.read()\n",
        "layer.make().read()\n",
    );
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&temp.path().join("main.u"), source);
    assert_eq!(c.inspect("api")["errors"], json!([]));
    for phase in 0..3 {
        if phase == 1 {
            c.open(&path, layer);
        } else if phase == 2 {
            c.notify(
                "textDocument/didClose",
                json!({"textDocument":{"uri":file(&path)}}),
            );
        }
        for marker in [
            "wrapped.§read",
            "made.§read",
            "inferred.§read",
            "layer.make().§read",
        ] {
            includes(&mut c, &uri, source, marker, "read");
        }
        let ty = c.call(
            "textDocument/typeDefinition",
            spot(&uri, source, "let ma§de"),
        );
        assert_eq!(ty[0]["uri"], file(&api), "{ty}");
        let def = c.call("textDocument/definition", spot(&uri, source, "made.re§ad"));
        assert_eq!(def[0]["uri"], file(&api), "{def}");
        assert_eq!(def[0]["range"]["start"]["line"], 1);
        let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
        assert_eq!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["label"] == ": Row")
                .count(),
            4,
            "{hints}"
        );
    }
    fs::write(&api, pyi.replace("read", "fetch")).unwrap();
    watched(&mut c, &api, 2);
    let site = spot(&uri, source, "made.§read");
    assert!(labels(&c.call("textDocument/completion", site.clone())).is_empty());
    assert_eq!(c.inspect("api")["errors"], json!([]));
    includes(&mut c, &uri, source, "made.§read", "fetch");
    assert!(!labels(&c.call("textDocument/completion", site)).contains(&"read"));
    c.finish();
}

#[test]
fn closed_wrappers_never_schedule_imports_or_cross_environments() {
    use super::flow::{includes, spot};
    let temp = tempfile::tempdir().unwrap();
    let other = temp.path().join("other");
    fs::create_dir(&other).unwrap();
    let layer = "use api as a\nuse unrelated\npub fn make() -> a.Row: a.make()\n";
    for dir in [temp.path(), other.as_path()] {
        fs::write(dir.join("layer.u"), layer).unwrap();
        write_module(&dir.join("unrelated.py"), "unexpected");
    }
    let api = temp.path().join("api.pyi");
    let pyi = "class Row:\n    def read(self) -> int: ...\ndef make() -> Row: ...\n";
    fs::write(&api, pyi).unwrap();
    fs::write(other.join("api.pyi"), pyi.replace("read", "other")).unwrap();
    let source = "use layer\nlet made = layer.make()\nmade.read(42)\n";
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    );
    let uri = c.open(&temp.path().join("main.u"), source);
    let peer = c.open(&other.join("main.u"), source);
    for doc in [&uri, &peer] {
        let refresh = c.call(
            "workspace/executeCommand",
            json!({"command":"u.python.inspect","arguments":[{"uri":doc}]}),
        );
        assert_eq!(refresh["inspected"], json!([]), "{refresh}");
        assert_eq!(status(&mut c, doc)["pending"], json!([]));
    }
    assert_eq!(
        named_inspection(&mut c, &uri, "api", false)["errors"],
        json!([])
    );
    includes(&mut c, &uri, source, "made.§read", "read");
    assert!(
        c.diagnostics(&uri)
            .iter()
            .any(|d| d["source"] == "u-python"),
        "{:?}",
        c.diagnostics(&uri)
    );
    let site = spot(&peer, source, "made.§read");
    assert!(!labels(&c.call("textDocument/completion", site.clone())).contains(&"read"));
    assert_eq!(
        named_inspection(&mut c, &peer, "api", false)["errors"],
        json!([])
    );
    includes(&mut c, &peer, source, "made.§read", "other");
    assert!(!labels(&c.call("textDocument/completion", site)).contains(&"read"));
    fs::write(&api, pyi.replace("read(self)", "read(self, index: int)")).unwrap();
    watched(&mut c, &api, 2);
    c.sync(&uri);
    assert!(
        !c.diagnostics(&uri)
            .iter()
            .any(|d| d["source"] == "u-python")
    );
    assert_eq!(
        named_inspection(&mut c, &uri, "api", false)["errors"],
        json!([])
    );
    includes(&mut c, &uri, source, "made.§read", "read");
    assert!(
        !c.diagnostics(&uri)
            .iter()
            .any(|d| d["source"] == "u-python")
    );
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"workspaceTrusted":false}}),
    );
    let site = spot(&uri, source, "made.§read");
    assert!(!labels(&c.call("textDocument/completion", site)).contains(&"read"));
    c.finish();
    for dir in [temp.path(), other.as_path()] {
        assert!(!dir.join("runs").exists());
    }
}

#[test]
fn subclass_fields_and_delegation_connect_bound_u_methods_to_inspected_python() {
    use super::flow::{includes, spot};
    let temp = tempfile::tempdir().unwrap();
    let host = temp.path().join("layers.py");
    fs::write(
        &host,
        r#"class Score:
    def read(self) -> int: return 1
class Layer:
    weight: Score
    def __init__(self, width: int): raise AssertionError("do not construct")
    def __call__(self, value: int) -> Score: raise AssertionError("do not evaluate")
class Base:
    def __call__(self, *args, **kwargs): return self._dispatch(*args, **kwargs)
    def _dispatch(self, *args, **kwargs):
        target = self.evaluate
        return target(*args, **kwargs)
    def evaluate(self, *args) -> None: raise NotImplementedError
"#,
    )
    .unwrap();
    let source = concat!(
        "use python as bridge\nuse layers as api\n",
        "fn initialize(net: any, width: int) {\n",
        "    net.hidden = api.Layer(width)\n",
        "    let final_layer = api.Layer(width)\n",
        "    net.output = final_layer\n",
        "}\n",
        "fn apply(net: any, sample: int, *, scale: int = 1) -> any {\n",
        "    let value = net.hidden(sample)\n",
        "    net.output(value.read() * scale)\n",
        "}\n",
        "let Net = bridge.subclass(\"Net\", api.Base, {\"__init__\": bridge.as_function(initialize), \"evaluate\": bridge.as_function(apply)})\n",
        "let model = Net(3)\n",
        "let result = model(sample: 1, scale: 2)\n",
        "result.read()\nmodel.output.weight.read()\n",
        "let alias = model\nalias(3).read()\n",
        "model.evaluate(4).read()\n",
        "model(unexpected: 5)\n",
        "Net.hidden\n",
    );
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&temp.path().join("model.u"), source);
    assert_eq!(c.inspect("layers")["errors"], json!([]));
    for (marker, member) in [
        ("net.§hidden(sample)", "hidden"),
        ("model.§output", "hidden"),
        ("model.§output", "output"),
        ("model.output.§weight", "weight"),
        ("model.output.weight.§read", "read"),
        ("result.§read", "read"),
        ("alias(3).§read", "read"),
        ("model.evaluate(4).§read", "read"),
    ] {
        includes(&mut c, &uri, source, marker, member);
    }
    let class = c.call("textDocument/completion", spot(&uri, source, "Net.§hidden"));
    assert!(!labels(&class).contains(&"hidden"));
    let info = c.call("textDocument/hover", spot(&uri, source, "model.out§put"));
    assert!(
        info["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("output: Layer"),
        "{info}"
    );
    for (marker, line) in [
        ("net.hid§den(sample)", 3),
        ("model.out§put", 5),
        ("model(sam§ple:", 7),
    ] {
        let target = c.call("textDocument/definition", spot(&uri, source, marker));
        assert_eq!(target[0]["uri"], uri, "{target}");
        assert_eq!(target[0]["range"]["start"]["line"], line, "{target}");
    }
    for (marker, line) in [("model.out§put", 2), ("let res§ult", 0)] {
        let target = c.call("textDocument/typeDefinition", spot(&uri, source, marker));
        assert_eq!(target[0]["uri"], file(&host), "{target}");
        assert_eq!(target[0]["range"]["start"]["line"], line, "{target}");
    }
    let signature = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "scale: §2"),
    );
    assert_eq!(signature["activeParameter"], 1, "{signature}");
    assert_eq!(
        signature["signatures"][0]["parameters"],
        json!([{"label":"sample: int"},{"label":"scale: int = 1"}]),
        "{signature}"
    );
    let layer = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "net.hidden(§sample"),
    );
    assert_eq!(
        layer["signatures"][0]["parameters"][0]["label"], "value: int",
        "{layer}"
    );
    let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
    for (line, label) in [
        (3, ": Layer"),
        (5, ": Layer"),
        (13, ": Score"),
        (17, "sample:"),
    ] {
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|hint| hint["position"]["line"] == line && hint["label"] == label),
            "{hints}"
        );
    }
    // The inferred callback is an editor hint. It is never evidence for a
    // diagnostic, even for the unexpected keyword above.
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn subclass_delegation_requires_a_unique_transparent_target_and_respects_explicit_call() {
    use super::flow::{includes, spot};
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("dispatch.py"),
        r#"class Proxy:
    def __call__(self, *args, **kwargs): return self.resolve(*args, **kwargs)
class Ambiguous:
    def __call__(self, *args, **kwargs):
        if args: return self.resolve(*args, **kwargs)
        return self.other(*args, **kwargs)
    def resolve(self, value: int) -> int: return value
    def other(self, value): return value
class Drop:
    def __call__(self, *args, **kwargs): return self.resolve(*args)
class Inject:
    def __call__(self, *args, **kwargs): return self.resolve(*args, n=1, **kwargs)
class Rebound:
    def __call__(self, *args, **kwargs):
        route = self.other
        route = self.resolve
        return route(*args, **kwargs)
class Conditional:
    def __call__(self, *args, **kwargs):
        route = self.resolve
        if args: route = self.other
        return route(*args, **kwargs)
class Repacked:
    def __call__(self, *args, **kwargs):
        if args: args = args[1:]
        return self.resolve(*args, **kwargs)
class Changed:
    def __call__(self, *args, **kwargs):
        if args: return self.resolve(*args, **kwargs)
        return self.other(0)
class Explicit:
    def __call__(self, *args, **kwargs) -> int: return self.resolve(*args, **kwargs)
"#,
    )
    .unwrap();
    let source = concat!(
        "use python\nuse dispatch as d\n",
        "class Result { fn valid() -> int: 1 }\n",
        "class Alternate { fn other() -> int: 2 }\n",
        "fn apply(instance: any, sample: int) -> Result: Result()\n",
        "fn alternate(instance: any, sample: int) -> Alternate: Alternate()\n",
        "let P = python.subclass(\"P\", d.Proxy, {\"resolve\": apply})\n",
        "let A = python.subclass(\"A\", d.Ambiguous, {\"resolve\": apply})\n",
        "let D = python.subclass(\"D\", d.Drop, {\"resolve\": apply})\n",
        "let I = python.subclass(\"I\", d.Inject, {\"resolve\": apply})\n",
        "let R = python.subclass(\"R\", d.Rebound, {\"resolve\": apply})\n",
        "let B = python.subclass(\"B\", d.Conditional, {\"resolve\": apply})\n",
        "let K = python.subclass(\"K\", d.Repacked, {\"resolve\": apply})\n",
        "let F = python.subclass(\"F\", d.Changed, {\"resolve\": apply})\n",
        "let T = python.subclass(\"T\", d.Explicit, {\"resolve\": apply})\n",
        "let C = python.subclass(\"C\", d.Proxy, {\"resolve\": apply, \"__call__\": alternate})\n",
        "P()(1).valid()\nA()(1).valid()\nD()(1).valid()\nI()(1).valid()\n",
        "R()(1).valid()\nT()(1).valid()\nC()(1).other()\n",
        "B()(1).valid()\nK()(1).valid()\nF()(1).valid()\n",
    );
    let mut c = Client::start(temp.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&temp.path().join("main.u"), source);
    assert_eq!(c.inspect("dispatch")["errors"], json!([]));
    includes(&mut c, &uri, source, "P()(1).§valid", "valid");
    includes(&mut c, &uri, source, "C()(1).§other", "other");
    for name in ["A", "D", "I", "R", "T", "B", "K", "F"] {
        let site = spot(&uri, source, &format!("{name}()(1).§valid"));
        let items = c.call("textDocument/completion", site);
        assert!(!labels(&items).contains(&"valid"), "{name}: {items}");
    }
    c.finish();
}

#[test]
fn subclass_fields_require_unique_receivers_and_unconditional_stable_writes() {
    use super::flow::{includes, spot};
    let temp = tempfile::tempdir().unwrap();
    let source = concat!(
        "use python\nuse builtins\n",
        "class Layer { fn read() -> int: 1 }\n",
        "fn initialize(net: any, enabled: bool) {\n",
        "    let count = 1\n",
        "    net.stable = Layer()\n",
        "    net.multiple = Layer()\n",
        "    net.multiple = count\n",
        "    net.replaced = Layer()\n",
        "    net.updated = count\n",
        "    net.external = Layer()\n",
        "    net.maybe = Layer()\n",
        "    if enabled { net.conditional = Layer(); net.maybe = 2 }\n",
        "    if !enabled { return }\n",
        "    net.late = Layer()\n",
        "}\n",
        "fn change(net: any) { net.replaced = 2; net.updated += 1 }\n",
        "fn shared(net: any) { net.ambiguous = Layer() }\n",
        "fn reassigned(net: any) { net = 1; net.unrelated = Layer() }\n",
        "let Net = python.subclass(\"Net\", builtins.object, {\"__init__\": initialize, \"reset\": change})\n",
        "let First = python.subclass(\"First\", builtins.object, {\"__init__\": shared})\n",
        "let Second = python.subclass(\"Second\", builtins.object, {\"__init__\": shared})\n",
        "let Third = python.subclass(\"Third\", builtins.object, {\"__init__\": reassigned})\n",
        "let model = Net(true)\nlet alias = model\nalias.external = 4\n",
        "model.stable.read()\nFirst().ambiguous\nSecond().ambiguous\nThird().unrelated\n",
    );
    let mut c = Client::start(temp.path(), json!({}));
    let uri = c.open(&temp.path().join("main.u"), source);
    includes(&mut c, &uri, source, "model.stable.§read", "read");
    let site = spot(&uri, source, "model.§stable");
    let list = c.call("textDocument/completion", site.clone());
    let names = labels(&list);
    assert!(
        names.contains(&"stable"),
        "{names:?} {:?}",
        c.diagnostics(&uri)
    );
    for excluded in [
        "multiple",
        "replaced",
        "updated",
        "external",
        "maybe",
        "conditional",
        "late",
    ] {
        assert!(!names.contains(&excluded), "{names:?}");
    }
    for marker in [
        "First().§ambiguous",
        "Second().§ambiguous",
        "Third().§unrelated",
    ] {
        let list = c.call("textDocument/completion", spot(&uri, source, marker));
        assert!(
            !labels(&list).contains(&"ambiguous") && !labels(&list).contains(&"unrelated"),
            "{list}"
        );
    }
    let mut refs = spot(&uri, source, "model.sta§ble");
    refs["context"] = json!({"includeDeclaration":true});
    let locations = c.call("textDocument/references", refs);
    assert_eq!(locations.as_array().unwrap().len(), 2, "{locations}");
    let shadow = temp.path().join("python.u");
    fs::write(
        &shadow,
        "pub fn subclass(name: str, base: any, methods: any) -> int: 2\n",
    )
    .unwrap();
    watched(&mut c, &shadow, 1);
    let list = c.call("textDocument/completion", site);
    assert!(!labels(&list).contains(&"stable"), "{list}");
    let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
    assert!(
        !hints
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| hint["position"]["line"] == 5 && hint["label"] == ": Layer"),
        "{hints}"
    );
    let outline = c.sync(&uri);
    assert!(
        !outline.to_string().contains("\"name\":\"stable\""),
        "{outline}"
    );
    c.finish();
}

fn contextual(uri: &str, module: &str, version: i64, live: bool) -> Value {
    json!({
        "command":"u.python.inspect",
        "arguments":[module,{"uri":uri,"version":version,"live":live}],
    })
}

#[test]
fn python_status_reports_exact_utf16_sites_in_unsaved_grouped_and_aliased_imports() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("local.u"), "pub fn value() -> int: 2\n").unwrap();
    fs::write(
        root.path().join("fixed.ui"),
        "module fixed\nfn value() -> int\n",
    )
    .unwrap();
    write_module(&root.path().join("fixed.py"), "unexpected");
    let path = root.path().join("main.u");
    fs::write(&path, "use never_from_disk\n").unwrap();
    let source = concat!(
        "let icon = \"🧪\"; use models as mm; use models.*\r\n",
        "use model.{\n",
        "  layers.Linear as Dense, layers.Softmax,\n",
        "  utils.{load as read, save},\n",
        "  data.*\n",
        "}\n",
        "use local\nuse local.value as v\n",
        "use fixed\nuse fixed.value as other\n",
        "use python as py\nlet ext = py.import_module(\"fixed\")\n",
        "use signals as again\nuse signals as duplicate\n",
        "# use unseen\nlet partial =\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&path, source);
    let info = status(&mut c, &uri);
    assert_eq!(info["version"], 1);
    assert_eq!(
        info["available"],
        json!([
            "fixed",
            "model.data",
            "model.layers.Linear",
            "model.layers.Softmax",
            "model.utils.load",
            "model.utils.save",
            "models",
            "signals",
        ])
    );
    let sites = |shift| {
        json!([
            {"module":"models","range":range(shift,17,33)},
            {"module":"models","range":range(shift,35,47)},
            {"module":"model.layers.Linear","range":range(shift+2,2,24)},
            {"module":"model.layers.Softmax","range":range(shift+2,26,40)},
            {"module":"model.utils.load","range":range(shift+3,9,21)},
            {"module":"model.utils.save","range":range(shift+3,23,27)},
            {"module":"model.data","range":range(shift+4,2,8)},
            {"module":"fixed","range":range(shift+11,27,34)},
            {"module":"signals","range":range(shift+12,0,20)},
            {"module":"signals","range":range(shift+13,0,24)},
        ])
    };
    assert_eq!(info["imports"], sites(0), "{info}");
    // The module set stays unchanged when every import moves by a line.
    c.notifications.clear();
    c.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri,"version":2},
            "contentChanges":[{"range":range(0,0,0),"text":"# 🧪\r\n"}],
        }),
    );
    let info = status(&mut c, &uri);
    assert_eq!(info["version"], 2);
    assert_eq!(info["imports"], sites(1), "{info}");
    assert!(
        c.notifications
            .iter()
            .any(|n| n["method"] == "u/pythonStatusChanged")
    );
    for (version, suffix) in [
        (3, "use hidden.{a,\n"),
        (4, "use hidden."),
        (5, "use hidden as"),
    ] {
        c.change(&uri, &format!("use models\n{suffix}"), version);
        let info = status(&mut c, &uri);
        assert_eq!(info["version"], version);
        assert_eq!(
            info["imports"],
            json!([{"module":"models","range":range(0,0,10)}])
        );
        assert_eq!(info["available"], json!(["models"]));
    }
    c.notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}));
    let closed = status(&mut c, &uri);
    assert!(closed["version"].is_null());
    assert_eq!(closed["imports"], json!([]));
    c.finish();
    assert!(!root.path().join("runs").exists());
}

#[test]
fn contextual_inspection_revalidates_pending_live_and_stale_imports() {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("models");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("__init__.py"), "").unwrap();
    fs::write(package.join("layer.pyi"), "def run() -> int: ...\n").unwrap();
    fs::write(
        package.join("layer.py"),
        r#"import os, time
with open("runs", "a") as output: output.write("live\n")
deadline = time.monotonic() + 5
while not os.path.exists("release") and time.monotonic() < deadline:
    time.sleep(0.01)
def run() -> int: return 42
"#,
    )
    .unwrap();
    write_module(&package.join("unrelated.py"), "unrelated");
    let source = "use models.{layer as m, unrelated as other}\nm.run()\n";
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("app.u"), source);
    let command = "workspace/executeCommand";
    let inspect = contextual(&uri, "models.layer", 1, false);
    let live = contextual(&uri, "models.layer", 1, true);
    let denied = |c: &mut Client, action| {
        let report = c.call(command, action);
        assert_eq!(report["inspected"], json!([]), "{report}");
        assert_eq!(report["errors"].as_array().unwrap().len(), 1, "{report}");
    };
    denied(&mut c, live.clone());
    assert_eq!(
        c.call(command, inspect.clone())["inspected"],
        json!(["models.layer"])
    );
    let declared = status(&mut c, &uri);
    assert_eq!(declared["declarations"], json!(["models.layer"]));
    assert_eq!(declared["imports"].as_array().unwrap().len(), 2);
    assert!(!root.path().join("runs").exists());
    let id = c.begin(command, live.clone());
    let pending = status(&mut c, &uri);
    assert_eq!(pending["pending"], json!(["models.layer"]));
    assert_eq!(
        pending["imports"],
        json!([{"module":"models.unrelated","range":range(0,24,42)}])
    );
    denied(&mut c, live.clone());
    denied(&mut c, inspect.clone());
    fs::write(root.path().join("release"), "").unwrap();
    let completed = c.read(id);
    assert_eq!(
        completed["result"]["inspected"],
        json!(["models.layer"]),
        "{completed}"
    );
    let loaded = status(&mut c, &uri);
    assert_eq!(loaded["loaded"], json!(["models.layer"]));
    assert_eq!(loaded["declarations"], json!([]));
    assert_eq!(loaded["imports"], declared["imports"]);
    assert_eq!(
        c.call(command, inspect)["inspected"],
        json!(["models.layer"])
    );
    c.change(&uri, "use models.layer as layer\n", 2);
    denied(&mut c, live);
    for name in ["models.unrelated", "models", "layer"] {
        denied(&mut c, contextual(&uri, name, 2, false));
    }
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"workspaceTrusted":false}}),
    );
    assert_eq!(status(&mut c, &uri)["imports"], json!([]));
    let id = c.begin(command, contextual(&uri, "models.layer", 2, true));
    assert_eq!(c.read(id)["error"]["code"], -32602);
    c.finish();
    assert_eq!(
        fs::read_to_string(root.path().join("runs")).unwrap(),
        "live\n"
    );
}

#[test]
fn contextual_inspection_does_not_authorize_discovered_children_or_shadowed_modules() {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("signals");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("__init__.pyi"), "from . import ops as ops\n").unwrap();
    write_module(&package.join("ops.py"), "child");
    fs::write(package.join("ops.pyi"), "def run() -> int: ...\n").unwrap();
    write_module(&root.path().join("selected.py"), "selected");
    let source = "use signals as s\nuse selected\ns.ops.run()\n";
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("main.u"), source);
    let command = "workspace/executeCommand";
    let select = contextual(&uri, "selected", 1, false);
    assert_eq!(
        c.call(command, contextual(&uri, "signals", 1, false))["inspected"],
        json!(["signals"])
    );
    let state = status(&mut c, &uri);
    assert_eq!(
        state["available"],
        json!(["selected", "signals.ops"]),
        "{state}"
    );
    assert_eq!(state["imports"].as_array().unwrap().len(), 2);
    let result = c.call(command, contextual(&uri, "signals.ops", 1, false));
    assert_eq!(result["inspected"], json!([]), "{result}");
    // A watched U interface can take precedence without a text edit.
    let shadow = root.path().join("selected.ui");
    fs::write(&shadow, "module selected\nfn run() -> int\n").unwrap();
    watched(&mut c, &shadow, 1);
    let state = status(&mut c, &uri);
    assert_eq!(state["version"], 1);
    assert_eq!(
        state["imports"],
        json!([{"module":"signals","range":range(0,0,16)}])
    );
    assert_eq!(c.call(command, select)["inspected"], json!([]));
    for args in [
        json!([{"uri":uri,"version":1}]),
        json!(["signals",{"uri":uri,"version":"1"}]),
        json!(["signals","selected",{"uri":uri,"version":1}]),
    ] {
        let id = c.begin(
            command,
            json!({"command":"u.python.inspect","arguments":args}),
        );
        assert_eq!(c.read(id)["error"]["code"], -32602);
    }
    c.finish();
    assert!(!root.path().join("runs").exists());
}

#[test]
fn interpreter_discovery_stays_inside_the_nearest_workspace_folder() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let nested = first.join("nested");
    let second = temp.path().join("second");
    let local = second.join("local");
    let outside = temp.path().join("outside");
    for dir in [&first, &nested, &second, &local, &outside] {
        fs::create_dir_all(dir.join("src")).unwrap();
    }
    let venv = |dir: &Path| {
        let env = dir.canonicalize().unwrap().join(".venv");
        fs::create_dir(&env).unwrap();
        fs::write(env.join("pyvenv.cfg"), "").unwrap();
        u_project::environment_interpreter(&env)
    };
    let first_python = venv(&first);
    let local_python = venv(&local);
    let fallback = if cfg!(windows) { "python" } else { "python3" };
    let mut command = Command::new(env!("CARGO_BIN_EXE_u-lsp"));
    command.env_remove("VIRTUAL_ENV");
    // VS Code starts the process in the first folder of a multi-root window.
    let mut c = Client::launch(&first, json!({"workspaceTrusted":true}), json!({}), command);
    let folders = [&second, &nested].map(|root| json!({"uri":file(root)}));
    c.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({"event":{"added":folders,"removed":[]}}),
    );
    let [one, two, inner, child, other] = [&first, &second, &nested, &local, &outside]
        .map(|dir| c.open(&dir.join("src/main.u"), "use sample\n"));
    assert_eq!(status(&mut c, &one)["interpreter"], json!(first_python));
    assert_eq!(status(&mut c, &two)["interpreter"], fallback);
    assert_eq!(status(&mut c, &inner)["interpreter"], fallback);
    assert_eq!(status(&mut c, &child)["interpreter"], json!(local_python));
    assert!(status(&mut c, &other)["interpreter"].is_null());

    // Neither an ancestor above the folder nor a symlink to a sibling
    // environment should change the selection.
    let _ancestor = venv(temp.path());
    assert_eq!(status(&mut c, &two)["interpreter"], fallback);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(first.join(".venv"), second.join(".venv")).unwrap();
        assert_eq!(status(&mut c, &two)["interpreter"], fallback);
    }
    c.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({"event":{"added":[],"removed":folders}}),
    );
    assert!(status(&mut c, &two)["interpreter"].is_null());
    assert_eq!(status(&mut c, &inner)["interpreter"], json!(first_python));
    c.finish();

    let mut command = Command::new(env!("CARGO_BIN_EXE_u-lsp"));
    let active = temp.path().join("active");
    command.env("VIRTUAL_ENV", &active);
    let mut c = Client::launch(&first, json!({"workspaceTrusted":true}), json!({}), command);
    let uri = c.open(&first.join("main.u"), "use sample\n");
    assert_eq!(
        status(&mut c, &uri)["interpreter"],
        json!(u_project::environment_interpreter(&active))
    );
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"pythonInterpreter":"chosen-python"}}),
    );
    assert_eq!(status(&mut c, &uri)["interpreter"], "chosen-python");
    assert!(status(&mut c, &other)["interpreter"].is_null());
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"workspaceTrusted":false,"pythonAutoInspect":true}}),
    );
    let state = status(&mut c, &uri);
    assert!(state["interpreter"].is_null() && state["automatic"] == false);
    let id = c.begin(
        "workspace/executeCommand",
        json!({"command":"u.python.inspect","arguments":["sample",{"uri":uri}]}),
    );
    assert_eq!(c.read(id)["error"]["code"], -32602);
    c.finish();
}

#[test]
fn restoring_the_inspection_budget_retries_a_failed_automatic_import() {
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("attempts");
    fs::write(
        temp.path().join("transient.py"),
        r#"from pathlib import Path
log = Path(__file__).with_name("attempts")
with log.open("a") as out:
    out.write("x")
if log.read_text() == "x":
    raise RuntimeError("first attempt failed")
def recovered() -> int:
    return 42
"#,
    )
    .unwrap();
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true, "pythonAutoInspect":true, "pythonInspectionTimeout":15}),
    );
    let uri = c.open(&temp.path().join("main.u"), "use transient\ntransient.\n");
    let start = Instant::now();
    loop {
        let state = status(&mut c, &uri);
        if state["failed"] == json!(["transient"]) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{state}");
        thread::sleep(Duration::from_millis(20));
    }
    // A different module's successful inspection cannot acknowledge this
    // one. Completions also must not launch an import for each keystroke.
    assert_eq!(c.inspect("types")["inspected"], json!(["types"]));
    let completion = |c: &mut Client| c.call("textDocument/completion", at(&uri, 1, 10));
    assert!(!labels(&completion(&mut c)).contains(&"recovered"));
    assert_eq!(status(&mut c, &uri)["failed"], json!(["transient"]));
    assert_eq!(fs::read_to_string(&log).unwrap(), "x");

    // Simulate restoring the editor setting. Use a deterministic import
    // failure above so this check does not depend on worker startup time.
    c.notify(
        "workspace/didChangeConfiguration",
        json!({"settings":{"u":{"python":{"inspectionTimeout":60}}}}),
    );
    await_modules(&mut c, &uri, &["transient"]);
    assert_eq!(status(&mut c, &uri)["failed"], json!([]));
    assert!(labels(&completion(&mut c)).contains(&"recovered"));
    assert_eq!(fs::read_to_string(&log).unwrap(), "xx");
    c.finish();
}
