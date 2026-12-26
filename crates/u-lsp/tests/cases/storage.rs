//! First-class U functions selected from collections and inferred branches.
use super::flow::{includes, spot};
use super::*;

fn snippets(root: &Path) -> Client {
    Client::with_capabilities(
        root,
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
}

fn hover(c: &mut Client, uri: &str, text: &str, marker: &str, expected: &str) {
    let result = c.call("textDocument/hover", spot(uri, text, marker));
    assert!(
        result["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains(expected)),
        "{marker}: expected {expected}, got {result}"
    );
}

fn active(c: &mut Client, uri: &str, text: &str, marker: &str, expected: &str) {
    let result = c.call("textDocument/signatureHelp", spot(uri, text, marker));
    let handle = result["activeSignature"]
        .as_u64()
        .unwrap_or_else(|| panic!("{marker}: {result}")) as usize;
    let slot = result["activeParameter"]
        .as_u64()
        .unwrap_or_else(|| panic!("{marker}: {result}")) as usize;
    let form = &result["signatures"][handle];
    assert_eq!(form["activeParameter"], slot, "{marker}: {result}");
    assert_eq!(
        form["parameters"][slot]["label"], expected,
        "{marker}: {result}"
    );
}

#[test]
fn inferred_references_distinguish_parameters_borrowed_slots_and_value_results() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"class Row { fn score() -> int: 1 }
fn keep<T>(item: T) -> T: item
fn read<T>(source: &T) -> T: *source
fn borrow<T>(source: &T) -> &T: source
fn first<T>(items: [&T]) -> T: *items[0]
fn apply(f: fn(&Row) -> int, input: &Row) -> int: f(input)
let rows = [Row()]
let alias = &rows
let slice = alias[:]
let slot = &alias[0]
let nested = &slot
let once = *nested
let owned = *once
let refs = [slot]
let data = {"x": slot}
let pair = (alias, slot)
let preserved = keep(slot)
let copied = read(slot)
let borrowed = borrow(slot)
let selected = first(refs)
let ordered = refs.as_sorted(key: |item| item.score())
let by_arg = apply(|entry| entry.score(), slot)
let handler: fn(&Row) -> int = |arg| arg.score()
let result = handler(slot)
let n = 3
let nref = &n
let nval = *nref
"#;
    let uri = c.open(&dir.path().join("borrow.u"), source);
    for (marker, expected) in [
        ("let al§ias", "alias: &[Row]"),
        ("let sli§ce", "slice: [Row]"),
        ("let sl§ot", "slot: &Row"),
        ("let nes§ted", "nested: & &Row"),
        ("let on§ce", "once: &Row"),
        ("let ow§ned", "owned: Row"),
        ("let re§fs", "refs: [&Row]"),
        ("let da§ta", "data: dict<str, &Row>"),
        ("let pa§ir", "pair: (&[Row], &Row)"),
        ("let pres§erved", "preserved: &Row"),
        ("let cop§ied", "copied: Row"),
        ("let bor§rowed", "borrowed: &Row"),
        ("let sel§ected", "selected: Row"),
        ("let ord§ered", "ordered: [&Row]"),
        ("|it§em|", "item: &Row"),
        ("|ent§ry|", "entry: &Row"),
        ("|ar§g|", "arg: &Row"),
        ("let han§dler", "handler(arg: &Row, /) -> int"),
        ("let nr§ef", "nref: &int"),
        ("let nv§al", "nval: int"),
        ("read<T>(sour§ce:", "source: &T"),
        (
            "refs.as_sor§ted",
            "fn as_sorted(*, key: fn(&Row) -> any, reverse: bool = false) -> [&Row]",
        ),
    ] {
        hover(&mut c, &uri, source, marker, expected);
    }
    for (marker, expected) in [
        ("handler(§slot)", "arg: &Row"),
        ("refs.as_sorted(§key", "key: fn(&Row) -> any"),
        ("apply(§|entry|", "f: fn(&Row) -> int"),
    ] {
        active(&mut c, &uri, source, marker, expected);
    }
    let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
    for (marker, expected) in [
        ("let slot§ =", ": &Row"),
        ("let owned§ =", ": Row"),
        ("|entry§|", ": &Row"),
    ] {
        let pos = &spot(&uri, source, marker)["position"];
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|hint| &hint["position"] == pos && hint["label"] == expected),
            "{marker}: {hints}"
        );
    }
    includes(&mut c, &uri, source, "entry.§score()", "score");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn inferred_references_to_callbacks_require_explicit_dereferencing() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"class Row { fn score() -> int: 1 }
fn inspect(source: &Row) -> int: source.score()
let row = Row()
let handlers = [inspect]
let saved = handlers[0]
let callback = &handlers[0]
let result = (*callback)(&row)
let f: fn(&Row) -> int = inspect
let indirect = &f
let other = (*indirect)(&row)

"#;
    let uri = c.open(&dir.path().join("callbacks.u"), source);
    hover(
        &mut c,
        &uri,
        source,
        "let call§back",
        "callback: &fn inspect(source: &Row) -> int",
    );
    hover(
        &mut c,
        &uri,
        source,
        "let ind§irect",
        "indirect: &fn(&Row) -> int",
    );
    active(&mut c, &uri, source, "(*callback)(§&row)", "source: &Row");
    active(&mut c, &uri, source, "(*indirect)(§&row)", "&Row");
    let list = c.call("textDocument/completion", spot(&uri, source, "\n§\n"));
    let find = |name: &str| {
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == name)
            .unwrap()
    };
    assert_eq!(find("saved")["insertTextFormat"], 2);
    for name in ["callback", "indirect"] {
        assert!(find(name).get("insertText").is_none());
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let invalid = format!("{source}callback(&row)\nindirect(&row)\n");
    c.change(&uri, &invalid, 2);
    for marker in ["\ncallback(§&row)", "\nindirect(§&row)"] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, &invalid, marker));
        assert!(help.is_null(), "{marker}: {help}");
    }
    c.finish();
}

#[test]
fn selected_functions_retain_defaults_variadics_generics_and_bound_methods() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"class Row { fn score() -> int: 1 }
class Label { fn render() -> str: "ok" }
class Encoder { fn encode(row: Row, *, width: int = 3) -> Label: Label() }
fn scale(x: int, factor: int = 2) -> int: x * factor
fn prep(*, x: int) -> int: x
fn total(*xs: int) -> int: sum(xs)
fn identity<T>(value: T) -> T: value
let scalers = [scale]
let stages = (prep, identity, Encoder().encode)
let sums = {"sum": total}
let ids = [identity]
let scale_one = scalers[0]
let run = stages[0]
let combine = sums["sum"]
let stage = stages[-1]
let values = collect(map(scalers[0], [1, 2]))
let predicted = next(map(stages[2], [Row()]))
let row = ids[0](Row())
let result = stage(row, width: 7)
let number = sums["sum"](1, 2, 3)
let prepared = stages[0](x: 1)
let single = scale_one(3)
let doubled = scalers[0](4, factor: 8)
let alias = combine(1, 3, 5)
let called = run(x: 4)
row.score()
result.render()
predicted.render()

"#;
    let uri = c.open(&dir.path().join("train.u"), source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, expected) in [
        ("scalers[0§](4", "factor: int = 2"),
        ("let scal§e_one", "fn scale(x: int, factor: int = 2) -> int"),
        ("let ru§n", "fn prep(*, x: int) -> int"),
        ("let com§bine", "fn total(*xs: int) -> int"),
        ("let va§lues", "values: [int]"),
        ("let pre§dicted", "predicted: Label"),
        ("let n§umber", "number: int"),
    ] {
        hover(&mut c, &uri, source, marker, expected);
    }
    for (marker, expected) in [
        ("scalers[0](4, factor: §8", "factor: int = 2"),
        ("stages[0](x: §1", "x: int"),
        ("sums[\"sum\"](1, 2, §3", "*xs: int"),
        ("combine(1, 3, §5", "*xs: int"),
        ("stage(row, width: §7", "width: int = 3"),
        ("ids[0](§Row()", "value: T"),
        ("scale_one(§3", "x: int"),
    ] {
        active(&mut c, &uri, source, marker, expected);
    }
    for (marker, member) in [
        ("row.§score", "score"),
        ("result.§render", "render"),
        ("predicted.§render", "render"),
        ("scalers[0](4, §factor", "factor:"),
        ("stage(row, §width", "width:"),
    ] {
        includes(&mut c, &uri, source, marker, member);
    }
    let items = c.call("textDocument/completion", spot(&uri, source, "\n\n§"));
    for (name, expected) in [
        ("scale_one", "scale_one(${1:x})$0"),
        ("run", "run(x: ${1:x})$0"),
        ("combine", "combine($0)"),
        ("stage", "stage(${1:row})$0"),
    ] {
        let item = items["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["label"] == name)
            .unwrap();
        assert_eq!(item["insertText"], expected, "{item}");
    }
    for name in ["scalers", "stages", "sums", "ids"] {
        let item = items["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["label"] == name)
            .unwrap();
        assert!(item.get("insertText").is_none(), "{item}");
    }
    let target = c.call(
        "textDocument/definition",
        spot(&uri, source, "stage(row, wi§dth"),
    );
    assert_eq!(target[0]["range"]["start"]["line"], 2, "{target}");
    let hints = c.call(
        "textDocument/inlayHint",
        json!({"textDocument":{"uri":uri}}),
    );
    let hint = spot(&uri, source, "scale_one(§3");
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["position"] == hint["position"] && t["label"] == "x:"),
        "{hints}"
    );
    let partial = format!("{source}stages[2](Row(), ");
    c.change(&uri, &partial, 2);
    active(
        &mut c,
        &uri,
        &partial,
        "stages[2](Row(), §",
        "width: int = 3",
    );
    includes(&mut c, &uri, &partial, "stages[2](Row(), §", "width:");
    c.finish();
}

#[test]
fn joined_functions_expose_only_arguments_accepted_by_every_alternative() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"fn scale(x: int, factor: int = 2) -> int: x * factor
fn shift(x: int, *, factor: int = 1) -> int: x + factor
fn required(x: int, *, factor: int) -> int: x + factor
fn offset(x: int, factor: int = 3) -> int: x + factor
fn render(x: int, *, factor: int = 1) -> str: str(x)
fn left(value: int) -> int: value
fn right(item: int) -> int: item
let ops = [scale, shift]
let dict = {"a": shift, "b": scale}
let both = [scale, required]
let selected = ops[0]
let either = if true: scale else: offset
let hidden = [left, right]
let printed = [scale, render]
let simple = selected(2)
let scaled = ops[0](4, factor: 3)
let changed = dict["a"](5, factor: 4)
let certain = both[1](6, factor: 2)
let plain = hidden[0](9)
let display = printed[1](7)
let result = either(8)
let mapped = collect(map(selected, [10]))
"#;
    let uri = c.open(&dir.path().join("choices.u"), source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, expected) in [
        ("let sele§cted", "fn(x: int, *, factor: int = ...) -> int"),
        ("let eit§her", "fn(x: int, factor: int = ...) -> int"),
        ("let bo§th", "fn(x: int, *, factor: int) -> int"),
        ("ops[0§](4", "fn(x: int, *, factor: int = ...) -> int"),
        ("let ma§pped", "mapped: [int]"),
        ("let dis§play", "int | str"),
    ] {
        hover(&mut c, &uri, source, marker, expected);
    }
    for (marker, expected) in [
        ("ops[0](4, factor: §3", "factor: int = ..."),
        ("dict[\"a\"](5, factor: §4", "factor: int = ..."),
        ("both[1](6, factor: §2", "factor: int"),
        ("selected(§2", "x: int"),
        ("hidden[0](§9", "int"),
    ] {
        active(&mut c, &uri, source, marker, expected);
    }
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "ops[0](4, §factor"),
    );
    assert!(labels(&items).contains(&"factor:"), "{:?}", labels(&items));
    assert!(!labels(&items).contains(&"x:"));
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "hidden[0](§9"),
    );
    assert!(
        !labels(&items)
            .iter()
            .any(|name| matches!(*name, "value:" | "item:"))
    );
    let hints = c.call(
        "textDocument/inlayHint",
        json!({"textDocument":{"uri":uri}}),
    );
    let position = &spot(&uri, source, "selected(§2")["position"];
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["position"] == *position && t["label"] == "x:"),
        "{hints}"
    );
    let partial = format!("{source}selected(1, ");
    c.change(&uri, &partial, 2);
    active(&mut c, &uri, &partial, "selected(1, §", "factor: int = ...");
    includes(&mut c, &uri, &partial, "selected(1, §", "factor:");
    c.finish();
}

#[test]
fn inferred_and_explicit_signatures_have_distinct_diagnostics_and_keyword_hints() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"fn scale(x: int, factor: int = 2) -> int: x * factor
fn shift(x: int, *, factor: int = 1) -> int: x + factor
fn prep(*, x: int) -> int: x
fn only(x: int, /) -> int: x
let stages = (prep, only)
let mixed = [scale, shift]
let named = [scale]
let projected: [fn(int) -> int] = [scale]
let explicit: fn(int, int) -> int = scale
let control = named[0](1)
let checked = projected[0](2)
let valid = explicit(3, 4)
let typed: fn(int) -> int = |arg| arg + 2
let answer = typed(5)
"#;
    let uri = c.open(&dir.path().join("boundaries.u"), source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    active(&mut c, &uri, source, "named[0](§1", "x: int");
    active(&mut c, &uri, source, "projected[0](§2", "int");
    active(&mut c, &uri, source, "explicit(3, §4", "int");
    for marker in ["projected[0](§2", "explicit(3, §4"] {
        let items = c.call("textDocument/completion", spot(&uri, source, marker));
        assert!(
            !labels(&items)
                .iter()
                .any(|n| matches!(*n, "x:" | "factor:"))
        );
    }
    let typed = c.call("textDocument/completion", spot(&uri, source, "typed(§5"));
    assert!(!labels(&typed).contains(&"arg:"));
    hover(
        &mut c,
        &uri,
        source,
        "let ty§ped",
        "typed(arg: int, /) -> int",
    );
    let errors = [
        ("stages[0](1)", "keyword-only"),
        ("stages[1](x: 2)", "positional-only"),
        ("mixed[0](4, 3)", "keyword-only"),
        ("named[0](1, factor: false)", "expected type int"),
        ("projected[0](x: 2)", "positional"),
        ("explicit(1)", "arguments"),
        ("typed(arg: 7)", "positional"),
    ];
    let mut edited = source.to_owned();
    for (bad, _) in errors {
        edited.push_str(bad);
        edited.push('\n');
    }
    c.change(&uri, &edited, 2);
    c.sync(&uri);
    let diagnostics = c.diagnostics(&uri);
    for (i, (bad, reason)) in errors.into_iter().enumerate() {
        let line = source.lines().count() + i;
        assert!(
            diagnostics
                .iter()
                .any(|d| d["range"]["start"]["line"] == line
                    && d["message"].as_str().is_some_and(|m| m.contains(reason))),
            "{bad}: {diagnostics:?}"
        );
    }
    c.change(&uri, source, 3);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn joined_imports_preserve_nominal_ownership_and_follow_unsaved_dependency_edits() {
    let root = tempfile::tempdir().unwrap();
    let mut c = snippets(root.path());
    let module = root.path().join("lib.u");
    let definitions = r#"pub class Record { fn value() -> int: 4 }
pub class Output { fn render() -> str: "ok" }
pub fn predict(input: Record, *, width: int=8) -> Output: Output()
pub fn encode(input: Record, *, width: int=6) -> Output: Output()
pub fn visit(input: Record, *, apply: fn(Record) -> int) -> int: apply(input)
pub fn inspect(input: Record, *, apply: fn(Record) -> int) -> int: apply(input)
pub let ops = [predict, encode]
"#;
    fs::write(&module, definitions).unwrap();
    let text = r#"use lib as m
use lib.{predict as infer, encode as project}
class Record { fn wrong() -> int: 0 }
class Output { fn wrong() -> int: 0 }
let local = [m.predict,m.encode]
let renamed = [infer,project]
let external = m.ops
let call = local[0]
let output = call(m.Record())
let named = renamed[0](m.Record())
let fetched = external[0](m.Record())
let visitors = [m.visit, m.inspect]
let result = visitors[0](m.Record(), apply: |record| record.value())
let choice = if true: m.predict else: m.encode
let branch = choice(m.Record())
let predictions = map(local[0], [m.Record()])
let pred = next(predictions)
output.render()
named.render()
fetched.render()
branch.render()
pred.render()
let single = (m.predict,)
let extra = single[0](m.Record(), width: 1)
let another = call(m.Record(), width: 4)
"#;
    let uri = c.open(&root.path().join("main.u"), text);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for marker in [
        "output.§render",
        "named.§render",
        "fetched.§render",
        "branch.§render",
        "pred.§render",
    ] {
        let items = c.call("textDocument/completion", spot(&uri, text, marker));
        assert!(
            labels(&items).contains(&"render") && !labels(&items).contains(&"wrong"),
            "{marker}: {:?}",
            labels(&items)
        );
    }
    let target = c.call(
        "textDocument/typeDefinition",
        spot(&uri, text, "out§put.render"),
    );
    assert_eq!(target[0]["uri"], file(&module), "{target}");
    assert_eq!(target[0]["range"]["start"]["line"], 1, "{target}");
    let site = spot(&uri, text, "single[0](m.Record(), wi§dth");
    let def = c.call("textDocument/definition", site.clone());
    assert_eq!(def[0]["uri"], file(&module), "{def}");
    assert_eq!(def[0]["range"]["start"]["line"], 2, "{def}");
    let shared = "call(m.Record(), wi§dth";
    hover(&mut c, &uri, text, shared, "width: int = ...");
    let ambiguous = c.call("textDocument/definition", spot(&uri, text, shared));
    assert!(ambiguous.is_null(), "{ambiguous}");
    let moved = format!("# model settings\n\n{definitions}");
    let dep = c.open(&module, &moved);
    let def = c.call("textDocument/definition", site);
    assert_eq!(def[0]["range"]["start"]["line"], 4, "{def}");
    let changed = moved.replace("width:", "size:");
    c.change(&dep, &changed, 2);
    c.sync(&uri);
    assert!(
        c.diagnostics(&uri)
            .iter()
            .any(|d| d["message"].as_str().is_some_and(|m| m.contains("width")))
    );
    let suggest = c.call(
        "textDocument/completion",
        spot(&uri, text, "call(m.Record(), §width"),
    );
    assert!(
        labels(&suggest).contains(&"size:") && !labels(&suggest).contains(&"width:"),
        "{:?}",
        labels(&suggest)
    );
    let fixed = text.replace("width:", "size:");
    c.change(&uri, &fixed, 2);
    active(&mut c, &uri, &fixed, "size: §4", "size: int = ...");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = fixed.replace("record.value()", "record.");
    c.change(&uri, &partial, 3);
    includes(&mut c, &uri, &partial, "record.§", "value");
    c.finish();
}
