//! Lazy prelude adapters over the framed editor protocol.
use super::flow::{includes, spot};
use super::*;

const HEADER: &str = r#"class Row { fn score() -> int: 7 }
class Label { fn render() -> str: "ok" }
fn* rows() -> Iterator<Row> { yield Row() }
fn pull() -> Row: Row()
fn identity<T>(value: T) -> T: value
"#;

fn hover(c: &mut Client, uri: &str, source: &str, marker: &str, expected: &str) {
    let result = c.call("textDocument/hover", spot(uri, source, marker));
    assert!(
        result["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains(expected)),
        "{marker}: expected {expected}, got {result}"
    );
}

fn active(c: &mut Client, uri: &str, text: &str, marker: &str) -> String {
    let help = c.call("textDocument/signatureHelp", spot(uri, text, marker));
    let signature = help["activeSignature"]
        .as_u64()
        .unwrap_or_else(|| panic!("{marker}: {help}")) as usize;
    let slot = help["activeParameter"]
        .as_u64()
        .unwrap_or_else(|| panic!("{marker}: {help}")) as usize;
    let form = &help["signatures"][signature];
    assert_eq!(form["activeParameter"], slot, "{marker}: {help}");
    form["parameters"][slot]["label"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn lazy_adapters_keep_generic_generator_items_and_callback_columns() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = r#"class Row { fn score() -> int: 7 }
class Label { fn render() -> str: "ok" }
fn* rows() -> Iterator<Row> { yield Row() }
fn pull() -> Row: Row()
fn identity<T>(value: T) -> T: value
let combine = map
let pairs = combine(|row, label| (row, label), rows(), [Label()], strict: true)
let transformed = map(|sample, tag| (sample.score(), tag.render()), rows(), [Label()])
let selected = filter(|item| item.score(), rows())
let kept = filter((), [Row()])
let values = map(identity, rows())
let waiting = iter(pull, ())
let cursor = iter([Row()])
let maybe = cursor.next()
let fallback = next(kept, Row())
let first = next(selected)
let mixed = next(iter([1]), "empty")
let entry, name = next(pairs)
let score, text = next(transformed)
let objects = collect(map(|x| x, rows()))
let raw = next(waiting)
let nested = map(|sample| sample, map(identity, rows()))
first.score()
entry.score()
name.render()
score.add(1)
text.upper()
fallback.score()
raw.score()
objects[0].score()
maybe.isSome()
for obj in values { obj.score() }
for current in nested { current.score() }
let saved = maybe.map(|present| present.score())
"#;
    let uri = c.open(&root.path().join("train.u"), source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, label) in [
        ("let pa§irs", "Iterator<(Row, Label)>"),
        ("let trans§formed", "Iterator<(int, str)>"),
        ("let sele§cted", "Iterator<Row>"),
        ("let ke§pt", "Iterator<Row>"),
        ("let val§ues", "Iterator<Row>"),
        ("let wa§iting", "Iterator<Row>"),
        ("let ma§ybe", "Option<Row>"),
        ("let fall§back", "fallback: Row"),
        ("let fi§rst", "first: Row"),
        ("let mi§xed", "int | str"),
        ("let obje§cts", "[Row]"),
        ("let ne§sted", "Iterator<Row>"),
        ("let sa§ved", "Option<int>"),
        ("|ro§w, label|", "row: Row"),
        ("|row, la§bel|", "label: Label"),
    ] {
        hover(&mut c, &uri, source, marker, label);
    }
    let hints = c.call(
        "textDocument/inlayHint",
        json!({"textDocument":{"uri":uri}}),
    );
    for label in [
        ": Iterator<(Row, Label)>",
        ": Iterator<(int, str)>",
        ": Option<Row>",
    ] {
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == label),
            "{label}: {hints}"
        );
    }
    let partial = source
        .replace("sample.score()", "sample.")
        .replace("item.score()", "item.");
    for (i, text) in [source, &partial].into_iter().enumerate() {
        if i != 0 {
            c.change(&uri, text, 2);
        }
        for (marker, name) in [
            ("sample.§", "score"),
            ("tag.§render", "render"),
            ("item.§", "score"),
            ("first.§score", "score"),
            ("entry.§score", "score"),
            ("name.§render", "render"),
            ("fallback.§score", "score"),
            ("raw.§score", "score"),
            ("objects[0].§score", "score"),
            ("maybe.§isSome", "isSome"),
            ("obj.§score", "score"),
            ("current.§score", "score"),
            ("present.§score", "score"),
        ] {
            includes(&mut c, &uri, text, marker, name);
        }
        let target = c.call(
            "textDocument/typeDefinition",
            spot(&uri, text, "na§me.render"),
        );
        assert_eq!(target[0]["range"]["start"]["line"], 1, "{target}");
        let definition = c.call("textDocument/definition", spot(&uri, text, "entry.sc§ore"));
        assert_eq!(definition[0]["range"]["start"]["line"], 0, "{definition}");
    }
    c.finish();
}

#[test]
fn stream_signatures_distinguish_positional_sources_and_keyword_options() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let text = format!(
        "{HEADER}{}",
        r#"let apply = map
let single = map(identity, rows())
let pair = apply(|x, y| x, rows(), [Label()], strict: true)
let triple = map(|a, b, c| c, ...([1], [2]), [Row()])
let wide = map(|a, b, c, d| d, [1], [2], [3], [4])
let chosen = filter((), rows())
let selected = filter(|item| item.score(), rows())
let first = next(chosen, Row())
let more = iter(pull, ())
let item = next(more)
let ordinary = iter([Label()])
"#
    );
    let uri = c.open(&root.path().join("hints.u"), &text);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, label) in [
        ("map(identity, §rows", "items: Iterable<T>"),
        ("apply(§|x,", "function: fn(A, B) -> U"),
        ("|x, y| x, §rows", "left: Iterable<A>"),
        ("rows(), §[Label", "right: Iterable<B>"),
        ("strict: §true", "strict: bool = false"),
        ("[2]), §[Row", "third: Iterable<C>"),
        ("[3], §[4]", "*iterables: Iterable<any>"),
        ("filter(§(),", "predicate: ()"),
        ("filter(§|item", "predicate: fn(T) -> any"),
        ("chosen, §Row()", "fallback: F"),
        ("iter(§pull", "function: fn() -> T"),
        ("pull, §()", "sentinel: any"),
        ("next(§more", "iterator: Iterator<T>"),
        ("iter(§[Label", "items: Iterable<T>"),
    ] {
        assert_eq!(active(&mut c, &uri, &text, marker), label, "{marker}");
    }
    for (marker, label) in [
        ("ma§p(identity", "strict: bool = false"),
        ("fil§ter((),", "predicate: ()"),
        ("ne§xt(chosen", "fallback: F, /) -> T | F"),
        ("it§er(pull", "function: fn() -> T, sentinel: any"),
    ] {
        hover(&mut c, &uri, &text, marker, label);
        let definition = c.call("textDocument/definition", spot(&uri, &text, marker));
        assert_eq!(
            definition[0]["uri"], "u://stdlib/core/prelude.u",
            "{marker}"
        );
    }
    let hints = c.call(
        "textDocument/inlayHint",
        json!({"textDocument":{"uri":uri}}),
    );
    let names = hints
        .as_array()
        .unwrap()
        .iter()
        .filter(|hint| hint["kind"] == 2)
        .map(|hint| hint["label"].as_str().unwrap())
        .collect::<Vec<_>>();
    for name in [
        "function:",
        "items:",
        "left:",
        "right:",
        "predicate:",
        "iterator:",
        "fallback:",
        "sentinel:",
    ] {
        assert!(names.contains(&name), "{name}: {names:?}");
    }
    assert!(!names.contains(&"strict:"));
    let completions = c.call(
        "textDocument/completion",
        spot(&uri, &text, "[Label()], §strict"),
    );
    assert!(labels(&completions).contains(&"strict:"));
    assert!(
        !labels(&completions)
            .iter()
            .any(|label| matches!(*label, "left:" | "right:" | "function:" | "items:"))
    );
    for (i, (tail, label)) in [
        ("map(|x, y| x, ", "items: Iterable<T>"),
        ("map(|x, y| x, rows(), ", "right: Iterable<B>"),
        ("map(|x,y,z| x, rows(), [Label()], ", "third: Iterable<C>"),
        ("map(identity, rows(), strict: ", "strict: bool = false"),
        ("filter((), ", "items: Iterable<T>"),
        ("iter(pull, ", "sentinel: any"),
        ("next(rows(), ", "fallback: F"),
    ]
    .into_iter()
    .enumerate()
    {
        let partial = format!("{HEADER}{tail}");
        c.change(&uri, &partial, i as u32 + 2);
        let marker = format!("{tail}§");
        assert_eq!(active(&mut c, &uri, &partial, &marker), label, "{marker}");
        let items = c.call("textDocument/completion", spot(&uri, &partial, &marker));
        assert_eq!(
            labels(&items).contains(&"strict:"),
            matches!(i, 1 | 2),
            "{marker}"
        );
    }
    let end = format!("{HEADER}\n");
    c.change(&uri, &end, 20);
    let items = c.call("textDocument/completion", spot(&uri, &end, "\n\n§"));
    for (name, snippet) in [
        ("map", "map(${1:function}, ${2:items})$0"),
        ("filter", "filter(${1:predicate}, ${2:items})$0"),
        ("next", "next(${1:iterator})$0"),
        ("iter", "iter(${1:items})$0"),
    ] {
        let item = items["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == name)
            .unwrap();
        assert_eq!(item["insertText"], snippet, "{item}");
    }
    c.finish();
}

#[test]
fn map_and_filter_project_callables_and_open_spreads_without_guessing_positions() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = format!(
        "{HEADER}{}",
        r#"fn* duplicate(item: Row) -> Iterator<Row> { yield item }
class Cursor {}
impl Iterator<Row> for Cursor { fn next() -> Option<Row>: Some(Row()) }
class Generator<T> { fn init(item: T) {} }
impl Iterator<Label> for Generator { fn next() -> Option<Label>: Some(Label()) }
class Encoder { fn encode(row: Row) -> Label: Label() }
class Box<T> { fn init(value: T) {} }
class Reader {}
impl fn(item: Row) -> Label for Reader: Label()
fn label(row: Row, flag: bool=true) -> Label: Label()
fn producer(flag: bool = true) -> Row: Row()
fn* sample() -> Iterator<Row> { yield from rows() }
let stream = map(duplicate, sample())
let nested = next(next(stream))
let native = next(Cursor())
let custom = next(Generator(Row()))
let generated = map(identity, Generator(Row()))
let callable = map(Reader(), rows())
let method = map(Encoder().encode, Cursor())
let wrapped = map(Box, rows())
let defaulted = map(label, rows())
let puller = iter(producer, ())
let pairs = map(|x,y| (x,y), ...([Row()], [Label()]))
let inputs = [[Row()],[Row()]]
let opened = map(|x,y| (x,y), ...inputs)
let fixed = map(|data, tag| (data.score(), tag.render()), ...inputs, [Label()])
let kept = filter(|item| item.score(), ...inputs)
let mixed = filter((), (1,"a"))
let first = map(next, [rows()])
let options = {"strict":true}
let flagged = map(identity, ...inputs, ...:options)
let left, right = next(opened)
nested.score()
native.score()
next(method).render()
left.score()
right.score()
next(flagged).score()
"#
    );
    let uri = c.open(&root.path().join("callables.u"), &source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, label) in [
        ("let st§ream", "Iterator<Iterator<Row>>"),
        ("let ca§llable", "Iterator<Label>"),
        ("let cu§stom", "custom: Label"),
        ("let gen§erated", "Iterator<Label>"),
        ("let me§thod", "Iterator<Label>"),
        ("let wr§apped", "Iterator<Box<Row>>"),
        ("let de§faulted", "Iterator<Label>"),
        ("let pu§ller", "Iterator<Row>"),
        ("let pa§irs", "Iterator<(Row, Label)>"),
        ("let op§ened", "Iterator<(Row, Row)>"),
        ("let fi§xed", "Iterator<(int, str)>"),
        ("let ke§pt", "Iterator<Row>"),
        ("let mi§xed", "Iterator<int | str>"),
        ("let fi§rst", "Iterator<Row>"),
        ("let fl§agged", "Iterator<Row>"),
    ] {
        hover(&mut c, &uri, &source, marker, label);
    }
    for (marker, member) in [
        ("nested.§score", "score"),
        ("native.§score", "score"),
        ("next(method).§render", "render"),
        ("left.§score", "score"),
        ("right.§score", "score"),
        ("next(flagged).§score", "score"),
    ] {
        includes(&mut c, &uri, &source, marker, member);
    }
    let partial = source
        .replace("data.score()", "data.")
        .replace("item.score()", "item.");
    c.change(&uri, &partial, 2);
    includes(&mut c, &uri, &partial, "data.§", "score");
    includes(&mut c, &uri, &partial, "tag.§render", "render");
    includes(&mut c, &uri, &partial, "item.§", "score");

    let ambiguous = format!(
        "{HEADER}{}",
        r#"let groups = [[Row()]]
let sets = [[Label()]]
map(|first, mid, last| (first., mid., last.), [Row()], ...groups, ...sets, [Label()])
"#
    );
    c.change(&uri, &ambiguous, 3);
    includes(&mut c, &uri, &ambiguous, "first.§", "score");
    includes(&mut c, &uri, &ambiguous, "last.§", "render");
    let items = c.call("textDocument/completion", spot(&uri, &ambiguous, "mid.§"));
    assert!(
        !labels(&items)
            .iter()
            .any(|n| matches!(*n, "score" | "render"))
    );
    c.finish();
}

#[test]
fn stream_contract_errors_and_shadowed_helpers_use_the_resolved_declaration() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = format!(
        "{HEADER}{}",
        r#"map(identity, [Row()], strict: 1)
map(identity, 1)
map(|x, y| x, rows())
map(function: identity, items: rows())
filter(7, rows())
filter(|r| r.render(), rows())
next([Row()])
next(rows(), fallback: Row())
iter(pull, sentinel: ())
iter(identity, ())
"#
    );
    let uri = c.open(&root.path().join("contract.u"), &source);
    c.sync(&uri);
    let diagnostics = c.diagnostics(&uri);
    for (n, expected) in [
        "expected type bool",
        "not iterable",
        "positional callback",
        "positional-only",
        "positional callback",
        "Row has no member",
        "next expects an iterator",
        "positional",
        "positional",
        "accepting zero arguments",
    ]
    .into_iter()
    .enumerate()
    {
        let line = HEADER.lines().count() + n;
        assert!(
            diagnostics
                .iter()
                .any(|d| d["range"]["start"]["line"] == line
                    && d["message"].as_str().is_some_and(|m| m.contains(expected))),
            "line {line}: {diagnostics:?}"
        );
    }
    let shadowed = r#"fn map(custom: int) -> str: "local"
fn filter(custom: int) -> int: custom
fn iter(custom: int) -> int: custom
fn next(custom: int) -> int: custom
let text = map(1)
let value = next(iter(filter(2)))
text.upper()
value.add(1)
"#;
    c.change(&uri, shadowed, 2);
    for marker in ["map(§1", "next(§iter", "iter(§filter", "filter(§2"] {
        assert_eq!(active(&mut c, &uri, shadowed, marker), "custom: int");
        let help = c.call("textDocument/signatureHelp", spot(&uri, shadowed, marker));
        assert_eq!(help["signatures"].as_array().unwrap().len(), 1);
    }
    includes(&mut c, &uri, shadowed, "text.§upper", "toUppercase");
    includes(&mut c, &uri, shadowed, "value.§add", "add");
    let items = c.call("textDocument/completion", spot(&uri, shadowed, "map(§1"));
    assert!(labels(&items).contains(&"custom:"));
    assert!(!labels(&items).contains(&"strict:"));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn inspected_python_iterators_survive_map_filter_next_and_supplier_calls() {
    const TYPES: &str = r#"class Row:
    def score(self) -> int: ...
class Result:
    def preview(self) -> str: ...
class Cursor:
    def __iter__(self) -> "Cursor": ...
    def __next__(self) -> Row: ...
def source() -> Cursor: ...
def encode(row: Row) -> Result: ...
def load() -> Row: ...
class Batches:
    def __iter__(self) -> Cursor: ...
def batches() -> Batches: ...
"#;
    const BODY: &str = r#"class Row { fn wrong() -> int: 1 }
let source = s.source()
let transformed = map(s.encode, source)
let result = next(transformed)
let direct = next(source)
let selected = filter(|entry| entry.score(), s.source())
let projected = map(|item| s.encode(item), s.source())
let lazy = iter(s.load, ())
let rows = map(|a, b| (a, b), s.source(), [s.load()], strict: true)
result.preview()
direct.score()
for sample in selected { sample.score() }
next(projected).preview()
next(lazy).score()
let left, right = next(rows)
left.score()
right.score()
let same = next(s.source(), s.load())
let mixed = next(s.source(), Row())
let unknown = py.import_module("sam" + "ples")
let opaque = next(map(unknown.encode, s.source()))
let groups = [[s.load()]]
let valid = next(iter(s.batches()))
let container = next(s.batches())
valid.score()
container
let via_spread = map(|sample| sample.score(), ...groups)
same.score()
mixed
opaque
"#;
    for (suffix, import) in [
        ("pyi", "use samples as s"),
        ("py", "let s = py.import_module(\"samples\")"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(format!("samples.{suffix}"));
        fs::write(&path, TYPES).unwrap();
        if suffix == "pyi" {
            fs::write(
                root.path().join("samples.py"),
                "raise RuntimeError('expected static declarations')\n",
            )
            .unwrap();
        }
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let source = format!("use python as py\n{import}\n{BODY}");
        let uri = c.open(&root.path().join("foreign.u"), &source);
        let before = c.call(
            "textDocument/completion",
            spot(&uri, &source, "direct.§score"),
        );
        assert!(!labels(&before).contains(&"score"), "{before}");
        let status = c.call("u/pythonStatus", json!({"uri":uri}));
        assert_eq!(status["available"], json!(["samples"]), "{status}");
        assert_eq!(status["loaded"], json!([]), "{status}");
        assert_eq!(c.inspect("samples")["errors"], json!([]));
        let status = c.call("u/pythonStatus", json!({"uri":uri}));
        assert_eq!(status["loaded"], json!(["samples"]), "{status}");
        assert_eq!(
            status["declarations"],
            if suffix == "pyi" {
                json!(["samples"])
            } else {
                json!([])
            }
        );
        for (marker, label) in [
            ("let trans§formed", "Iterator<Result>"),
            ("let proj§ected", "Iterator<Result>"),
            ("let se§lected", "Iterator<Row>"),
            ("let la§zy", "Iterator<Row>"),
            ("let ro§ws", "Iterator<(Row, Row)>"),
            ("let via_s§pread", "Iterator<int>"),
        ] {
            hover(&mut c, &uri, &source, marker, label);
        }
        for (marker, member) in [
            ("result.§preview", "preview"),
            ("direct.§score", "score"),
            ("next(projected).§preview", "preview"),
            ("next(lazy).§score", "score"),
            ("left.§score", "score"),
            ("right.§score", "score"),
            ("same.§score", "score"),
            ("valid.§score", "score"),
            ("selected { sample.§score", "score"),
        ] {
            let items = c.call("textDocument/completion", spot(&uri, &source, marker));
            let names = labels(&items);
            assert!(
                names.contains(&member) && !names.contains(&"wrong"),
                "{marker}: {names:?}"
            );
        }
        for (method, marker, line) in [
            ("definition", "result.pr§eview", 3),
            ("typeDefinition", "dir§ect.score", 0),
            ("definition", "left.sc§ore", 1),
        ] {
            let target = c.call(
                &format!("textDocument/{method}"),
                spot(&uri, &source, marker),
            );
            assert_eq!(target[0]["uri"], file(&path), "{target}");
            assert_eq!(target[0]["range"]["start"]["line"], line, "{target}");
        }
        assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
        let partial = source
            .replace("entry.score()", "entry.")
            .replace("container\n", "container.\n")
            .replace("sample.score(), ...groups", "sample., ...groups")
            .replace("\nmixed\nopaque\n", "\nmixed.\nopaque.\n");
        c.change(&uri, &partial, 2);
        includes(&mut c, &uri, &partial, "entry.§", "score");
        includes(&mut c, &uri, &partial, "sample.§, ...groups", "score");
        for marker in ["mixed.§", "opaque.§", "container.§"] {
            let items = c.call("textDocument/completion", spot(&uri, &partial, marker));
            assert!(
                !labels(&items)
                    .iter()
                    .any(|name| matches!(*name, "score" | "wrong" | "preview")),
                "{marker}: {items}"
            );
        }
        c.finish();
    }
}

#[test]
fn explicit_stream_projections_have_only_the_declared_positional_slots() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = format!(
        "{HEADER}{}",
        r#"let apply: fn(fn(Row) -> Label, [Row]) -> Iterator<Label> = map
let keep: fn((), [Row]) -> Iterator<Row> = filter
let step: fn(Iterator<Row>, Row) -> Row = next
let supply: fn(fn() -> Row, ()) -> Iterator<Row> = iter
let labels = apply(|x| Label(), [Row()])
let selected = keep((), [Row()])
let first = step(selected, Row())
let stream = supply(pull, ())
first.score()
next(labels).render()
next(stream).score()
"#
    );
    let uri = c.open(&root.path().join("projected.u"), &source);
    for (marker, label) in [
        ("apply(§|x|", "fn(Row) -> Label"),
        ("keep(§()", "()"),
        ("step(selected, §Row", "Row"),
        ("supply(§pull", "fn() -> Row"),
    ] {
        assert_eq!(active(&mut c, &uri, &source, marker), label, "{marker}");
        let help = c.call("textDocument/signatureHelp", spot(&uri, &source, marker));
        assert_eq!(help["signatures"].as_array().unwrap().len(), 1);
    }
    includes(&mut c, &uri, &source, "first.§score", "score");
    includes(&mut c, &uri, &source, "next(labels).§render", "render");
    includes(&mut c, &uri, &source, "next(stream).§score", "score");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));

    let partial = format!("{source}apply(|sample| sample., [Row()], ");
    c.change(&uri, &partial, 2);
    includes(&mut c, &uri, &partial, "sample.§", "score");
    let items = c.call(
        "textDocument/completion",
        spot(&uri, &partial, "sample., [Row()], §"),
    );
    assert!(!labels(&items).contains(&"strict:"));
    c.finish();
}
