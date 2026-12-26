//! New U syntax exercised against a live server over the editor protocol.
use super::flow::{includes, spot};
use super::*;

fn definition(c: &mut Client, uri: &str, source: &str, marker: &str) -> Value {
    let locations = c.call("textDocument/definition", spot(uri, source, marker));
    assert_eq!(locations[0]["uri"], uri, "{marker}: {locations}");
    locations[0]["range"].clone()
}

#[test]
fn qualified_patterns_navigate_and_rename_variants_separately_from_payloads() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let path = root.path().join("api.u");
    let api = "pub enum Color<T> { Red(T) Blue }\n";
    fs::write(&path, api).unwrap();
    let library = c.open(&path, api);
    let source = r#"use api
class Leaf { fn read() -> int: 1 }
let shade: api.Color<Leaf> = api.Color::Red(Leaf())
let explicit = match shade {
    api.Color::Red(Red): Red.read()
    api.Color::Blue: 0
}
let dotted = match shade { api.Color.Red(other): other.read(); api.Color.Blue: 0 }
let bare = match shade { Red(value): value.read(); Blue: 0 }
let option = Option::Some(Leaf())
let number = match option { Option::Some(item): item.read(); Option::None: 0 }
"#;
    let uri = c.open(&root.path().join("match.u"), source);
    let here = |marker| spot(&uri, source, marker);
    for marker in [
        "::R§ed(Leaf",
        "::R§ed(Red",
        "Color.R§ed(other",
        "{ R§ed(value",
    ] {
        let def = c.call("textDocument/definition", here(marker));
        assert_eq!(def[0]["uri"], library, "{marker}: {def}");
        assert_eq!(def[0]["range"], range(0, 20, 23), "{marker}");
    }
    for marker in ["Red.§read", "other.§read", "value.§read", "item.§read"] {
        includes(&mut c, &uri, source, marker, "read");
    }
    let variant = c.call("textDocument/definition", here("::So§me(item"));
    assert_eq!(
        variant,
        c.call("textDocument/definition", here("::So§me(Leaf"))
    );
    assert!(
        variant[0]["uri"]
            .as_str()
            .is_some_and(|uri| uri.starts_with("u://stdlib/core/"))
    );
    let methods = c.call("textDocument/completion", here("Option::§Some(item"));
    assert!(labels(&methods).contains(&"Some") && labels(&methods).contains(&"None"));
    assert!(!labels(&methods).contains(&"unwrapOr"));
    includes(&mut c, &uri, source, "Color::§Red(Red", "Blue");
    assert_eq!(
        definition(&mut c, &uri, source, "R§ed.read"),
        range(4, 19, 22)
    );
    let prepare = c.call("textDocument/prepareRename", here("::Re§d(Red"));
    assert_eq!(prepare["range"], range(4, 15, 18));
    let mut rename = here("::Re§d(Red");
    rename["newName"] = json!("Crimson");
    let edits = c.call("textDocument/rename", rename);
    assert_eq!(edits["changes"][&library][0]["range"], range(0, 20, 23));
    let local = edits["changes"][&uri].as_array().unwrap();
    assert_eq!(local.len(), 4, "{edits}");
    assert!(local.iter().any(|edit| edit["range"] == range(4, 15, 18)));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (i, (suffix, in_pattern)) in [
        ("match option { Option::", true),
        ("match option { Option::Some(v): v; Option::", true),
        ("match option { Option::Some(v): Option::", false),
        ("Option::", false),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{source}let pending = {suffix}");
        c.change(&uri, &text, i as u32 + 2);
        let members = c.call(
            "textDocument/completion",
            spot(&uri, &text, &format!("let pending = {suffix}§")),
        );
        assert!(labels(&members).contains(&"Some"), "{suffix}");
        assert_eq!(
            labels(&members).contains(&"unwrapOr"),
            !in_pattern,
            "{suffix}"
        );
    }
    let event = "enum Event { Move { x: int, y: int } Pair(int, int) Idle }\n";
    for (i, (suffix, expected)) in [
        ("match Event::Idle { Event::", "Move(${1:x}, ${2:y})$0"),
        ("Event::", "Move(x: ${1:x}, y: ${2:y})$0"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{event}let pending = {suffix}");
        c.change(&uri, &text, i as u32 + 6);
        let members = c.call(
            "textDocument/completion",
            spot(&uri, &text, &format!("let pending = {suffix}§")),
        );
        let snippet = |name: &str| {
            members["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["label"] == name)
                .unwrap()["insertText"]
                .clone()
        };
        assert_eq!(snippet("Move"), expected);
        if i == 0 {
            assert_eq!(snippet("Pair"), "Pair(${1:value1}, ${2:value2})$0");
        }
    }
    c.finish();
}

#[test]
fn contextual_lambdas_share_types_across_hover_completion_signatures_hints_and_rename() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Leaf { fn read() -> int: 1 }\n",
        "fn evaluate(value: Leaf, f: fn(Leaf) -> int) -> int: f(value)\n",
        "fn use_key<T>(item: T, key: fn(T) -> int) -> int: key(item)\n",
        "let leaf = 0\n",
        "let direct: fn(Leaf) -> int = |leaf| leaf.read()\n",
        "let mixed: fn(Leaf, int) -> int = |item, n: int| item.read() + n\n",
        "let applied = evaluate(Leaf(), |arg| arg.read())\n",
        "let generic = use_key(Leaf(), key: |value| value.read())\n",
        "let order = sorted([Leaf()], key: |row| row.read())\n",
        "let best = max(Leaf(), Leaf(), key: |winner| winner.read())\n",
        "let low = min([Leaf()], key: |entry| entry.read(), default: 0)\n",
        "let plain = |free| free\n",
        "let explicit = sorted([Leaf()], key: |raw: any| raw.read())\n",
        "direct(Leaf())\nmixed(Leaf(), 2)\n",
        "let mask: fn(int) -> int = |bit| bit | 2\n",
        "let flag = true || false\n",
        "let thunk = || 4\n",
    );
    let uri = c.open(&root.path().join("lambdas.u"), text);
    let at_spot = |marker: &str| spot(&uri, text, marker);
    for marker in [
        "leaf.§read",
        "item.§read",
        "arg.§read",
        "value.§read",
        "row.§read",
        "winner.§read",
        "entry.§read",
    ] {
        includes(&mut c, &uri, text, marker, "read");
        assert_eq!(definition(&mut c, &uri, text, marker), range(0, 16, 20));
    }
    for (marker, expected) in [
        ("|le§af|", "leaf: Leaf"),
        ("|item, n: int| it§em", "item: Leaf"),
        ("|arg| ar§g", "arg: Leaf"),
        ("|value| val§ue", "value: Leaf"),
        ("|row| ro§w", "row: Leaf"),
        ("|winner| win§ner", "winner: Leaf"),
        ("|entry| ent§ry", "entry: Leaf"),
        ("|free| fr§ee", "free: any"),
        ("|raw: any| ra§w", "raw: any"),
        ("let dir§ect", "direct(leaf: Leaf, /) -> int"),
        ("let mi§xed", "mixed(item: Leaf, n: int, /) -> int"),
        ("let pla§in", "plain(free: any)"),
        ("bit| bi§t", "bit: int"),
        ("let fl§ag", "flag: bool"),
    ] {
        let hover = c.call("textDocument/hover", at_spot(marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{marker}: {hover}"
        );
    }
    assert_eq!(
        active_label(&mut c, &uri, text, "direct(§Leaf"),
        "leaf: Leaf"
    );
    assert_eq!(
        active_label(&mut c, &uri, text, "mixed(Leaf(), §2"),
        "n: int"
    );
    let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
    let hint_at = |marker: &str| {
        let position = &at_spot(marker)["position"];
        hints
            .as_array()
            .unwrap()
            .iter()
            .find(|hint| hint["position"] == *position)
            .map(|hint| &hint["label"])
    };
    for marker in [
        "|leaf§|",
        "|item§,",
        "|arg§|",
        "|value§|",
        "|row§|",
        "|winner§|",
        "|entry§|",
    ] {
        assert_eq!(hint_at(marker), Some(&json!(": Leaf")), "{marker}: {hints}");
    }
    for marker in ["|free§|", "|raw§: any|", "|item, n§: int|"] {
        assert!(hint_at(marker).is_none(), "{marker}: {hints}");
    }
    let mut p = at_spot("leaf| le§af");
    p["newName"] = json!("record");
    let edits = c.call("textDocument/rename", p);
    let changes = edits["changes"][&uri].as_array().unwrap();
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert!(
        changes.iter().all(|e| e["range"]["start"]["line"] == 4),
        "{changes:?}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn contextual_lambda_completion_recovers_missing_member_names() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let prefix = concat!(
        "class Leaf { fn read() -> int: 1 }\n",
        "fn apply(fn_arg: fn(Leaf) -> int) -> int: fn_arg(Leaf())\n",
        "fn select<T>(fn_arg: fn(T) -> int, item: T) -> int: fn_arg(item)\n",
    );
    let uri = c.open(&root.path().join("partial.u"), prefix);
    for (i, suffix) in [
        "let direct: fn(Leaf) -> int = |x| x.",
        "apply(|x| x.)",
        "select(|x| x., Leaf())",
        "sorted([Leaf()], key: |x| x.)",
        "[Leaf()].as_sorted(key: |x| x.)",
        "let order = [Leaf()].to_sorted\norder(key: |x| x.)",
        "max(Leaf(), Leaf(), key: |x| x.",
        "min([Leaf()], default: 0, key: |x| x.)",
    ]
    .iter()
    .enumerate()
    {
        let partial = format!("{prefix}{suffix}");
        c.change(&uri, &partial, i as u32 + 2);
        includes(&mut c, &uri, &partial, "x| x.§", "read");
    }
    c.finish();
}

#[test]
fn contextual_lambda_respects_callback_provenance_after_import_edits() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("kit.u");
    let initial = concat!(
        "pub class Leaf { fn original() -> int: 1 }\n",
        "pub fn score(f: fn(Leaf) -> int) -> int: f(Leaf())\n",
        "pub fn group(f: fn([Leaf]) -> int) -> int: f([Leaf()])\n",
    );
    fs::write(&library, initial).unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let lib = c.open(&library, initial);
    let text = concat!(
        "use kit\nclass Leaf { fn unrelated() -> int: 0 }\n",
        "let test = kit.score(|arg| arg.original())\n",
        "let group = kit.group(|rows| rows[0].original())\n",
    );
    let uri = c.open(&root.path().join("main.u"), text);
    includes(&mut c, &uri, text, "rows[0].§original", "original");
    let query = spot(&uri, text, "arg.§original");
    let before = c.call("textDocument/completion", query.clone());
    assert!(labels(&before).contains(&"original"), "{before}");
    assert!(!labels(&before).contains(&"unrelated"), "{before}");
    c.change(
        &lib,
        &initial
            .replace("Leaf", "Stem")
            .replace("original", "revised"),
        2,
    );
    includes(&mut c, &uri, text, "rows[0].§original", "revised");
    let after = c.call("textDocument/completion", query);
    assert!(labels(&after).contains(&"revised"), "{after}");
    assert!(!labels(&after).contains(&"original"), "{after}");
    let hint = c.call("textDocument/hover", spot(&uri, text, "|ar§g|"));
    assert!(
        hint["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("arg: Stem")),
        "{hint}"
    );
    c.finish();
}

#[test]
fn contextual_lambda_native_key_uses_inspected_items_but_dynamic_calls_stay_open() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("paint.pyi"),
        concat!(
            "class Pixel:\n    def shade(self) -> int: ...\n",
            "def pixels() -> list[Pixel]: ...\n",
            "def unknown(f): ...\n",
        ),
    )
    .unwrap();
    let mut c = Client::start(root.path(), json!({"workspaceTrusted": true}));
    let text = concat!(
        "use paint\n",
        "let ordered = sorted(paint.pixels(), key: |cell| cell.shade())\n",
        "let top = max(paint.Pixel(), paint.Pixel(), key: |best| best.shade())\n",
        "paint.unknown(|free| free.shade())\n",
    );
    let uri = c.open(&root.path().join("paint_keys.u"), text);
    assert_eq!(c.inspect("paint")["errors"], json!([]));
    for marker in ["cell.§shade", "best.§shade"] {
        includes(&mut c, &uri, text, marker, "shade");
    }
    let hover = c.call("textDocument/hover", spot(&uri, text, "|fr§ee|"));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("free: any")),
        "{hover}"
    );
    let unknown = c.call("textDocument/completion", spot(&uri, text, "free.§shade"));
    assert!(!labels(&unknown).contains(&"shade"), "{unknown}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn dictionary_get_uses_positional_fallback_and_preserves_member_types() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Leaf { fn read() -> int: 1 }\n",
        "let data = {\"x\": Leaf()}\n",
        "let old = data.get(\"x\")\n",
        "let good = data.get(\"y\", Leaf())\n",
        "let mixed = data.get(\"z\", 2)\n",
        "let lookup = data.get\n",
        "let alias = lookup(\"a\", Leaf())\n",
        "alias.read()\n",
        "good.read()\n",
        "class Custom { fn get(label: str, other: bool) -> int: 1 }\n",
        "Custom().get(\"name\", other: true)\n",
    );
    let uri = c.open(&root.path().join("get.u"), text);
    let here = |marker: &str| spot(&uri, text, marker);
    for (marker, n, label) in [
        ("data.get(§\"x\"", 0, "key: str"),
        ("data.get(\"y\", §Leaf", 1, "fallback: F"),
        ("lookup(\"a\", §Leaf", 1, "fallback: F"),
    ] {
        let help = c.call("textDocument/signatureHelp", here(marker));
        assert_eq!(help["activeSignature"], n, "{help}");
        assert_eq!(
            help["signatures"][0]["label"], "fn get(key: str, /) -> any",
            "{help}"
        );
        assert_eq!(
            help["signatures"][1]["label"], "fn get<F>(key: str, fallback: F, /) -> Leaf | F",
            "{help}"
        );
        assert_eq!(active_label(&mut c, &uri, text, marker), label);
        let items = c.call("textDocument/completion", here(marker));
        assert!(
            !labels(&items)
                .iter()
                .any(|name| matches!(*name, "key:" | "fallback:")),
            "{items}"
        );
    }
    for (marker, expected) in [
        ("let go§od", "good: Leaf"),
        ("let mi§xed", "mixed: Leaf | int"),
        (
            "data.ge§t(\"y\"",
            "fn get<F>(key: str, fallback: F, /) -> Leaf | F",
        ),
    ] {
        let hover = c.call("textDocument/hover", here(marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{hover}"
        );
    }
    includes(&mut c, &uri, text, "good.§read", "read");
    includes(&mut c, &uri, text, "alias.§read", "read");
    let help = c.call("textDocument/signatureHelp", here("other: §true"));
    assert_eq!(help["signatures"].as_array().unwrap().len(), 1, "{help}");
    assert_eq!(
        help["signatures"][0]["parameters"][1]["label"], "other: bool",
        "{help}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = format!("{text}data.get(\"missing\", ");
    c.change(&uri, &partial, 2);
    assert_eq!(
        active_label(&mut c, &uri, &partial, "\"missing\", §"),
        "fallback: F"
    );
    let partial = format!("{text}data.get(\"missing\", Leaf()).");
    c.change(&uri, &partial, 3);
    includes(&mut c, &uri, &partial, "Leaf()).§", "read");
    c.finish();
}

#[test]
fn contextual_lambda_hints_and_partial_members_survive_wrapping_expressions() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let prefix = "class Leaf { fn read() -> int: 1 }\n";
    let uri = c.open(&root.path().join("nested_callbacks.u"), prefix);
    for (n, suffix) in [
        "let choose: fn(Leaf) -> int = if true { |x| x.read() } else { |a| 2 }",
        "let choose: fn(Leaf) -> int = match Some(2) { Some(k): |a| k\n None: |x| x.read() }",
        "let choose: fn(Leaf) -> int = try { |a| 1 } except { |x| x.read() }",
        "fn make() -> fn(Leaf) -> int { let seed = 3\n |x| x.read() }",
        "fn make() -> fn(Leaf) -> int { return |x| x.read() }",
        "let outer: fn(int) -> fn(Leaf) -> int = |factor| |x| x.read()",
        "let outer: fn(int) -> fn(Leaf) -> int = |factor| { return |x| x.read() }",
        "let callback: fn(Leaf) -> int = |prior| 2\ncallback = |x| x.read()",
        "fn apply(callback: fn(Leaf) -> int = |x| x.read()) -> int: callback(Leaf())",
        "let callbacks: [fn(Leaf) -> int] = [|x| x.read()]",
        "let callbacks: dict<str, fn(Leaf) -> int> = {\"x\": |x| x.read()}",
        "let pair: (int, fn(Leaf) -> int) = (2, |x| x.read())",
    ]
    .iter()
    .enumerate()
    {
        let text = format!("{prefix}{suffix}");
        c.change(&uri, &text, 2 * n as u32 + 2);
        includes(&mut c, &uri, &text, "x| x.§read", "read");
        let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
        let pos = &spot(&uri, &text, "|x§|")["position"];
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["position"] == *pos && h["label"] == ": Leaf"),
            "{suffix}: {hints}"
        );
        assert!(
            c.diagnostics(&uri).is_empty(),
            "{suffix}: {:?}",
            c.diagnostics(&uri)
        );
        let partial = text.replace("x.read()", "x.");
        c.change(&uri, &partial, 2 * n as u32 + 3);
        includes(&mut c, &uri, &partial, "x| x.§", "read");
    }
    c.finish();
}

#[test]
fn dictionary_and_generator_bindings_are_visible_on_both_sides_of_the_colon() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Leaf { fn code() -> int: 7 }\n",
        "let leaf = [Leaf()]\n",
        "let lookup = {node.code(): node for node in leaf if node.code() > 0}\n",
        "lookup[7].code()\n",
        "let stream = (leaf for leaf in leaf if leaf.code() > 0)\n",
        "for element in stream { element.code() }\n",
        "let again = enumerate(value for key, value in lookup)\n",
        "for index, value in again { value.code() }\n",
        "leaf[0].code()\n",
    );
    let uri = c.open(&root.path().join("lazy.u"), source);
    for marker in [
        "{node.§code",
        "lookup[7].§code",
        "element.§code",
        "value.§code",
        "leaf[0].§code",
    ] {
        includes(&mut c, &uri, source, marker, "code");
    }
    let key = definition(&mut c, &uri, source, "{no§de.code");
    assert_eq!(key, definition(&mut c, &uri, source, "(): no§de for"));
    assert_eq!(key, definition(&mut c, &uri, source, "if no§de.code"));
    assert_eq!(
        definition(&mut c, &uri, source, "leaf in le§af if"),
        range(1, 4, 8)
    );
    assert_ne!(
        definition(&mut c, &uri, source, "(le§af for"),
        range(1, 4, 8)
    );
    let mut rename = spot(&uri, source, "{n§ode.code");
    rename["newName"] = json!("entry");
    let edits = c.call("textDocument/rename", rename);
    assert_eq!(
        edits["changes"][&uri].as_array().unwrap().len(),
        4,
        "{edits}"
    );
    for (marker, expected) in [
        ("let look§up =", "dict<int, Leaf>"),
        ("let str§eam =", "Iterator<Leaf>"),
        ("let ag§ain =", "Iterator<(int, Leaf)>"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{hover}"
        );
    }
    let help = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "key, value in lo§okup"),
    );
    assert_eq!(help["activeSignature"], 0, "{help}");
    assert_eq!(help["activeParameter"], 0, "{help}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (i, (suffix, marker)) in [
        ("let result = {item.: item for item in leaf}", "{item.§:"),
        (
            "let result = {item.code(): item. for item in leaf}",
            "item.§ for",
        ),
        ("let result = (item. for item in leaf)", "(item.§ for"),
    ]
    .into_iter()
    .enumerate()
    {
        let edited = format!("{source}{suffix}");
        c.change(&uri, &edited, i as u32 + 2);
        includes(&mut c, &uri, &edited, marker, "code");
    }
    c.finish();
}

#[test]
fn aggregate_consumers_retain_promoted_results_and_start_labels() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "let squares = collect(i * i for i in range(5))\n",
        "let total = sum(squares, start: 0.5)\n",
        "let plus = sum(range(6), 1.0)\n",
        "let low = min(squares)\n",
        "let high = max(squares)\n",
        "let valid = all_of(i >= 0 for i in squares)\n",
        "let present = any_of(i == 4 for i in squares)\n",
    );
    let uri = c.open(&root.path().join("aggregates.u"), source);
    for (name, ty) in [
        ("squares", "[int]"),
        ("total", "float"),
        ("plus", "float"),
        ("low", "int"),
        ("high", "int"),
        ("valid", "bool"),
        ("present", "bool"),
    ] {
        let hover = c.call(
            "textDocument/hover",
            spot(&uri, source, &format!("let §{name} =")),
        );
        let expected = format!("let {name}: {ty}");
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(&expected)),
            "{expected}: {hover}"
        );
    }
    for marker in ["start: §0.5", "range(6), §1.0"] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        let active = help["activeSignature"].as_u64().unwrap() as usize;
        assert_eq!(help["activeParameter"], 1, "{help}");
        assert_eq!(
            help["signatures"][active]["parameters"][1]["label"], "start: any = 0",
            "{help}"
        );
    }
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "squares, §start:"),
    );
    assert!(labels(&items).contains(&"start:"));
    assert!(!labels(&items).contains(&"items:"));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn variadic_calls_separate_collection_bindings_and_argument_labels() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let source = concat!(
        "class Leaf { fn read() -> int: 1 }\n",
        "class Runner { fn select(prefix: str, /, *, target: Leaf, count: int = 1) -> Leaf: target }\n",
        "fn choose(first: int, /, *more: any, pick: any, extra: int = 1, **options: any) -> any: pick\n",
        "fn from_rest(*items: any, fallback: any = items[0]) -> any: fallback\n",
        "fn named(**kw: any) -> any { kw.items()\n kw[\"kw\"] }\n",
        "fn typed(*args: Leaf, **opts: Leaf) -> int: args[0].read() + opts[\"one\"].read()\n",
        "let alias = choose\n",
        "let receiver = Runner()\n",
        "let method = receiver.select\n",
        "from_rest(Leaf(), Leaf()).read()\n",
        "named(kw: Leaf()).read()\n",
        "alias(1, 2, 3, pick: Leaf(), custom: 4).read()\n",
        "receiver.select(\"a\", target: Leaf()).read()\n",
        "typed(...[Leaf()], ...:{\"one\": Leaf()})\n",
    );
    let uri = c.open(&root.path().join("variadic.u"), source);
    for marker in [
        "args[0].§read()",
        "opts[\"one\"].§read()",
        "Leaf(), Leaf()).§read()",
        "kw: Leaf()).§read()",
        "custom: 4).§read()",
        "target: Leaf()).§read()",
    ] {
        includes(&mut c, &uri, source, marker, "read");
    }
    includes(&mut c, &uri, source, "kw.§items()", "items");
    for (marker, expected) in [
        ("fallback: any = ite§ms", "items: [any]"),
        ("k§w.items", "kw: dict<str, any>"),
        ("named(k§w:", "**kw: any"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{expected} {hover}"
        );
    }
    for (marker, expected, slot) in [
        ("alias(§1", "first: int", 0),
        ("2, §3, pick:", "*more: any", 1),
        ("pick: §Leaf()", "pick: any", 2),
        ("custom: §4", "**options: any", 4),
        ("target: §Leaf()", "target: Leaf", 1),
    ] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        assert_eq!(help["activeParameter"], slot, "{marker} {help}");
        assert_eq!(
            help["signatures"][0]["parameters"][slot as usize]["label"], expected,
            "{marker} {help}"
        );
    }
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "2, 3, §pick:"),
    );
    let choices = labels(&items);
    for name in ["pick:", "extra:"] {
        assert!(choices.contains(&name), "{choices:?}");
    }
    for name in ["first:", "more:", "options:"] {
        assert!(!choices.contains(&name), "{choices:?}");
    }
    for (marker, label, snippet) in [
        (
            "alias = cho§ose",
            "choose",
            "choose(${1:first}, pick: ${2:pick})$0",
        ),
        (
            "method = receiver.sel§ect",
            "select",
            "select(${1:prefix}, target: ${2:target})$0",
        ),
    ] {
        let items = c.call("textDocument/completion", spot(&uri, source, marker));
        let entry = items["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["label"] == label)
            .unwrap();
        assert_eq!(entry["insertText"], snippet);
    }
    assert_eq!(
        definition(&mut c, &uri, source, "named(k§w:"),
        range(4, 11, 13)
    );
    assert!(
        c.call(
            "textDocument/prepareRename",
            spot(&uri, source, "named(k§w:")
        )
        .is_null()
    );
    let mut rename = spot(&uri, source, "named(**k§w:");
    rename["newName"] = json!("supplied");
    let edits = c.call("textDocument/rename", rename);
    let edits = edits["changes"][&uri].as_array().unwrap();
    assert_eq!(edits.len(), 3, "{edits:?}");
    assert!(
        edits
            .iter()
            .all(|e| e["range"]["start"]["line"].as_u64().unwrap() < 6)
    );
    let mut rename = spot(&uri, source, "pi§ck: any");
    rename["newName"] = json!("selected");
    let edits = c.call("textDocument/rename", rename);
    assert_eq!(
        edits["changes"][&uri].as_array().unwrap().len(),
        3,
        "{edits}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn call_markers_survive_generic_interfaces_and_callable_implementations() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Leaf { fn read() -> int: 1 }\n",
        "interface Sink<T> { fn send(first: T, /, *more: T, tag: str = ..., **labels: int) -> T }\n",
        "class Queue {}\n",
        "impl Sink<Leaf> for Queue {\n",
        " fn send(first: Leaf, /, *more: Leaf, tag: str = \"ok\", **labels: int) -> Leaf: first\n",
        "}\n",
        "class Op {}\n",
        "impl fn(x: any, /, *, out: any = x, **opts: bool) -> any for Op { out }\n",
        "let sink: Sink<Leaf> = Queue()\n",
        "let apply = Op()\n",
        "sink.send(Leaf(), Leaf(), tag: \"k\", extra: 4).read()\n",
        "apply(Leaf(), flag: true).read()\n",
    );
    let uri = c.open(&root.path().join("dispatch.u"), source);
    includes(&mut c, &uri, source, "extra: 4).§read()", "read");
    includes(&mut c, &uri, source, "flag: true).§read()", "read");
    for (marker, expected, slot) in [
        ("Leaf(), §Leaf(), tag", "*more: Leaf", 1),
        ("tag: §\"k\"", "tag: str = ...", 2),
        ("extra: §4", "**labels: int", 3),
        ("flag: §true", "**opts: bool", 2),
    ] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        assert_eq!(help["activeParameter"], slot, "{marker} {help}");
        let signature = &help["signatures"][0];
        assert_eq!(
            signature["parameters"][slot as usize]["label"], expected,
            "{marker} {help}"
        );
        if marker.starts_with("flag:") {
            assert_eq!(
                signature["label"],
                "fn Op(x: any, /, *, out: any = x, **opts: bool) -> any"
            );
        }
    }
    let choices = c.call(
        "textDocument/completion",
        spot(&uri, source, "apply(Leaf(), §flag:"),
    );
    assert!(labels(&choices).contains(&"out:"));
    assert!(!labels(&choices).contains(&"x:"));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn exception_bindings_are_instances_scoped_to_their_own_handlers() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("faults.py"),
        concat!(
            "class Token:\n    def read(self) -> int: return 1\n",
            "class Broken(ValueError):\n    def recover(self) -> Token: return Token()\n",
        ),
    )
    .unwrap();
    let mut c = Client::with_capabilities(
        root.path(),
        json!({"workspaceTrusted":true}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let source = concat!(
        "use faults\n",
        "class Outer { fn marker() -> int: 1 }\n",
        "let err = Outer()\n",
        "let result = try { faults.Token() }\n",
        "except faults.Broken as err { err.recover() }\n",
        "except as other { raise other }\n",
        "finally { err.marker() }\n",
        "result.read()\n",
        "err.marker()\n",
        "let fallback = try { raise faults.Broken() } except faults.Broken as problem { problem.recover() } except { raise }\n",
        "fallback.read()\n",
    );
    let uri = c.open(&root.path().join("handlers.u"), source);
    assert_eq!(c.inspect("faults")["errors"], json!([]));
    for (marker, name) in [
        ("err.§recover", "recover"),
        ("problem.§recover", "recover"),
        ("result.§read", "read"),
        ("fallback.§read", "read"),
        ("finally { err.§marker", "marker"),
        ("\nerr.§marker()", "marker"),
        ("raise faults.§Broken()", "Broken"),
    ] {
        includes(&mut c, &uri, source, marker, name);
    }
    let choices = c.call(
        "textDocument/completion",
        spot(&uri, source, "faults.Bro§ken as err"),
    );
    let class = choices["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "Broken")
        .unwrap();
    assert!(class.get("insertText").is_none(), "{class}");
    assert_eq!(
        definition(&mut c, &uri, source, "er§r.recover"),
        range(4, 24, 27)
    );
    assert_eq!(
        definition(&mut c, &uri, source, "finally { er§r.marker"),
        range(2, 4, 7)
    );
    assert_eq!(
        definition(&mut c, &uri, source, "raise oth§er"),
        range(5, 10, 15)
    );
    let hover = c.call("textDocument/hover", spot(&uri, source, "as er§r {"));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("err: Broken")),
        "{hover}"
    );
    let mut rename = spot(&uri, source, "er§r.recover");
    rename["newName"] = json!("fault");
    let edits = c.call("textDocument/rename", rename);
    let edits = edits["changes"][&uri].as_array().unwrap();
    assert_eq!(edits.len(), 2);
    assert!(edits.iter().all(|e| e["range"]["start"]["line"] == 4));
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "finally { §err.marker"),
    );
    for label in ["try", "except", "finally", "raise", "err"] {
        assert!(labels(&items).contains(&label), "{label}");
    }
    assert!(!labels(&items).contains(&"other"));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (i, suffix) in [
        "try { 0 } except faults.Broken as caught { caught.\n",
        "try: 0 except faults.Broken as caught: caught.",
    ]
    .iter()
    .enumerate()
    {
        let partial = format!("use faults\n{suffix}");
        c.change(&uri, &partial, i as u32 + 2);
        includes(&mut c, &uri, &partial, "caught.§", "recover");
    }
    c.finish();
}

#[test]
fn f_string_fields_use_real_calls_scopes_and_utf16_coordinates() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(
        root.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":true}),
    );
    let source = r##"class Gauge { fn read(scale: int, *, offset: int = 0) -> int: scale + offset }
fn show(text: str, suffix: str) -> str: text + suffix
let meter = Gauge()
let loss = 0.125
let report = f"😀 # meter {{meter}} {meter.read(2, offset: 3)} {loss=:.2f}" # actual
let nested = show(f"λ {meter.read(5, offset: 6)}", "!")
report.len()
f"{nested}".len()
let debug = f"{meter.read(8)=}"
let decoy = f"literal
use hidden
{{meter.read(0)}} {1}"
"##;
    let uri = c.open(&root.path().join("interpolation.u"), source);
    for (marker, member) in [
        ("meter.§read(2", "read"),
        ("meter.§read(5", "read"),
        ("meter.§read(8", "read"),
        ("report.§len", "len"),
        ("{nested}\".§len", "len"),
    ] {
        includes(&mut c, &uri, source, marker, member);
    }
    assert_eq!(
        definition(&mut c, &uri, source, "{me§ter.read(2"),
        range(2, 4, 9)
    );
    assert_eq!(
        definition(&mut c, &uri, source, "read(2, off§set:"),
        range(0, 37, 43)
    );
    assert_eq!(definition(&mut c, &uri, source, "{los§s=:"), range(3, 4, 8));
    let hover = c.call("textDocument/hover", spot(&uri, source, "let rep§ort ="));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("let report: str")),
        "{hover}"
    );
    for (marker, expected) in [
        ("read(2, offset: §3", "offset: int = 0"),
        ("read(5, offset: §6", "offset: int = 0"),
        ("}\", §\"!\"", "suffix: str"),
        ("read(§8", "scale: int"),
    ] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        let active = help["activeParameter"].as_u64().unwrap() as usize;
        assert_eq!(
            help["signatures"][0]["parameters"][active]["label"], expected,
            "{marker} {help}"
        );
    }
    // Quoted names and escaped braces are ordinary text, even when they
    // spell a valid import or would otherwise resolve to a local symbol.
    for marker in [
        "# me§ter",
        "{{me§ter}}",
        "{{meter.re§ad(0)",
        "use hid§den",
        "=:.§2f",
    ] {
        let items = c.call("textDocument/completion", spot(&uri, source, marker));
        assert!(labels(&items).is_empty(), "{marker}");
        assert!(
            c.call("textDocument/definition", spot(&uri, source, marker))
                .is_null(),
            "{marker}"
        );
    }
    let status = c.call("u/pythonStatus", json!({"uri":uri}));
    for state in ["loaded", "available", "pending", "failed"] {
        assert_eq!(status[state], json!([]), "{status}");
    }
    let mut rename = spot(&uri, source, "{me§ter.read(2");
    rename["newName"] = json!("sensor");
    let edits = c.call("textDocument/rename", rename);
    let edits = edits["changes"][&uri].as_array().unwrap();
    assert_eq!(edits.len(), 4, "{edits:?}");
    for (edit, marker) in edits.iter().zip([
        "let §meter =",
        "{§meter.read(2",
        "{§meter.read(5",
        "{§meter.read(8",
    ]) {
        assert_eq!(
            edit["range"]["start"],
            spot(&uri, source, marker)["position"],
            "{marker} {edit}"
        );
    }
    let row = source.lines().nth(4).unwrap();
    let mut area = at(&uri, 4, 0);
    area["range"] = range(4, 0, row.encode_utf16().count() as u32);
    let tokens = c.call("textDocument/semanticTokens/range", area);
    let mut ranges = vec![];
    let mut previous_end = 0;
    let mut start = 0;
    let (entries, rest) = tokens["data"].as_array().unwrap().as_chunks::<5>();
    assert!(rest.is_empty());
    for (i, token) in entries.iter().enumerate() {
        assert_eq!(token[0], if i == 0 { 4 } else { 0 });
        start += token[1].as_u64().unwrap();
        assert!(
            start >= previous_end,
            "overlapping semantic tokens {tokens}"
        );
        let width = token[2].as_u64().unwrap();
        assert!(width > 0);
        previous_end = start + width;
        ranges.push((start, width, token[3].as_u64().unwrap()));
    }
    for (marker, width, kind) in [
        ("§meter.read(2", 5, 8),
        ("meter.§read(2", 4, 13),
        ("§offset: 3", 6, 7),
        ("{loss§=:", 1, 20),
        ("=§:.2f", 4, 18),
        ("§# actual", 8, 17),
    ] {
        let at = spot(&uri, source, marker)["position"]["character"]
            .as_u64()
            .unwrap();
        assert!(
            ranges.contains(&(at, width, kind)),
            "{marker} {at} {ranges:?}"
        );
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let base = source.split_once("let report").unwrap().0;
    for (i, fragment) in ["f\"😀 {meter.}\"", "f\"😀 {meter.", "f\"😀 {meter.:.2f}\""]
        .iter()
        .enumerate()
    {
        let text = format!("{base}let report = {fragment}");
        c.change(&uri, &text, i as u32 + 2);
        includes(&mut c, &uri, &text, "{meter.§", "read");
    }
    for (i, fragment) in ["f\"unfinished", "f\"{meter.read(1)}", "\"unfinished"]
        .iter()
        .enumerate()
    {
        let text = format!("{base}let report = {fragment}\nuse hidden\n");
        c.change(&uri, &text, i as u32 + 5);
        let status = c.call("u/pythonStatus", json!({"uri":uri}));
        for state in ["loaded", "available", "pending", "failed"] {
            assert_eq!(status[state], json!([]), "{fragment} {status}");
        }
        let items = c.call("textDocument/completion", spot(&uri, &text, "use hid§den"));
        assert!(labels(&items).is_empty(), "{fragment} {items}");
    }
    c.finish();
}

#[test]
fn membership_marks_only_the_contextual_not_and_keeps_both_operands() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Row { fn id() -> int: 2 }\n",
        "let row = Row()\n",
        "let index = {\"a\": 1}\n",
        "let not = row.id()\n",
        "let missing = not not in index.values()\n",
        "let found = row.id() in index.values()\n",
    );
    let uri = c.open(&root.path().join("membership.u"), source);
    for marker in ["let mis§sing =", "let fo§und ="] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(": bool")),
            "{hover}"
        );
    }
    includes(&mut c, &uri, source, "found = row.§id()", "id");
    includes(&mut c, &uri, source, "not in index.§values()", "values");
    assert_eq!(
        definition(&mut c, &uri, source, "= no§t not in"),
        range(3, 4, 7)
    );
    let mut p = at(&uri, 4, 14);
    p["range"] = range(4, 14, 24);
    let data = c.call("textDocument/semanticTokens/range", p);
    assert_eq!(
        data["data"],
        json!([4, 14, 3, 8, 0, 0, 4, 3, 15, 0, 0, 4, 2, 15, 0])
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn comparison_chains_visit_shared_operands_once_and_color_contextual_not() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Row { fn id(scale: int = 1) -> int: scale }\n",
        "let row = Row()\n",
        "let not = row.id()\n",
        "let values = [2, 3]\n",
        "let within = row.id() < row.id(scale: 2) <= row.id(scale: 3)\n",
        "let outside = 0 < not not in values\n",
        "let equal = 1 == not != 0\n",
    );
    let uri = c.open(&root.path().join("chain.u"), source);
    let at = |s| spot(&uri, source, s);
    for marker in ["let wit§hin", "let out§side", "let equ§al"] {
        let hover = c.call("textDocument/hover", at(marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(": bool")),
            "{hover}"
        );
    }
    for marker in ["within = row.§id", "< row.§id", "<= row.§id"] {
        includes(&mut c, &uri, source, marker, "id");
    }
    assert_eq!(
        definition(&mut c, &uri, source, "0 < no§t not in"),
        range(2, 4, 7)
    );
    let help = c.call("textDocument/signatureHelp", at("scale: §2"));
    assert_eq!(
        help["signatures"][0]["parameters"][0]["label"],
        "scale: int = 1"
    );
    let mut request = at("0 < §not not in");
    request["range"] = range(5, 18, 28);
    let data = c.call("textDocument/semanticTokens/range", request);
    assert_eq!(
        data["data"],
        json!([5, 18, 3, 8, 0, 0, 4, 3, 15, 0, 0, 4, 2, 15, 0])
    );
    let mut rename = at("let n§ot =");
    rename["newName"] = json!("sample");
    let edits = c.call("textDocument/rename", rename);
    assert_eq!(
        edits["changes"][&uri].as_array().unwrap().len(),
        3,
        "{edits}"
    );
    let def = c.call("textDocument/definition", at("2) §<= row"));
    assert_eq!(def[0]["uri"], "u://stdlib/core/primitives.u", "{def}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = format!("{source}let more = 0 < row.id() < row.");
    c.change(&uri, &partial, 2);
    includes(&mut c, &uri, &partial, "more = 0 < row.id() < row.§", "id");
    c.finish();
}

#[test]
fn comparison_chains_use_adjacent_python_protocols_and_keep_mask_results_conservative() {
    let root = tempfile::tempdir().unwrap();
    let module = root.path().join("scores.pyi");
    fs::write(
        &module,
        r#"class Mask:
    def count(self) -> int: ...
class Score:
    def __gt__(self, other: int) -> Mask: ...
    def __le__(self, other: int) -> Mask: ...
    def __eq__(self, other: int) -> Mask: ...
    def __ne__(self, other: int) -> Mask: ...
    def __lt__(self, other: int) -> Mask: ...
    def __ge__(self, other: int) -> Mask: ...
def read(*, limit: int = ...) -> Score: ...
"#,
    )
    .unwrap();
    let source = concat!(
        "use scores\n",
        "let score = scores.read()\n",
        "let hits = 0 < scores.read(limit: 2) <= 4\n",
        "hits.count()\n",
        "(1 == score != 0).count()\n",
        "(3 > score >= 1).count()\n",
        "let mixed = 1 < score < 3 in [1, 3]\n",
        "mixed.count()\n",
        "let invalid = 0 < scores.read(limti: 3) < 4\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("mask.u"), source);
    let at = |s| spot(&uri, source, s);
    let before = c.call("textDocument/hover", at("let hi§ts"));
    assert!(
        !before["contents"]["value"]
            .as_str()
            .unwrap_or("")
            .contains("hits: bool"),
        "{before}"
    );
    assert_eq!(c.inspect("scores")["errors"], json!([]));
    for marker in ["hits.§count", "!= 0).§count", ">= 1).§count"] {
        includes(&mut c, &uri, source, marker, "count");
    }
    let mixed = c.call("textDocument/completion", at("mixed.§count"));
    assert!(!labels(&mixed).contains(&"count"), "{mixed}");
    let hover = c.call("textDocument/hover", at("let hi§ts"));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("hits: Mask")),
        "{hover}"
    );
    for (marker, method, line) in [
        ("hits = 0 §< scores", "__gt__", 3),
        ("limit: 2) <§= 4", "__le__", 4),
        ("(1 §== score", "__eq__", 5),
        ("score !§= 0", "__ne__", 6),
        ("(3 §> score", "__lt__", 7),
        ("score >§= 1", "__ge__", 8),
    ] {
        let def = c.call("textDocument/definition", at(marker));
        assert_eq!(def[0]["uri"], file(&module), "{marker}: {def}");
        assert_eq!(def[0]["range"]["start"]["line"], line, "{marker}: {def}");
        let hover = c.call("textDocument/hover", at(marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(method)),
            "{marker}: {hover}"
        );
    }
    let diagnostics = c.diagnostics(&uri);
    // The final membership test may return bool, which does not expose
    // Mask.count. The misspelled keyword in a shared operand reports once.
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    assert_eq!(diagnostics[0]["source"], "u");
    assert_eq!(diagnostics[0]["range"]["start"]["line"], 7);
    assert_eq!(diagnostics[1]["code"], "python.unknown-keyword");
    assert_eq!(diagnostics[1]["range"]["start"]["line"], 8);
    c.finish();
}

#[test]
fn sorting_uses_positional_items_and_keyword_only_options() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Leaf { fn read() -> int: 1 }\n",
        "fn score(x: Leaf) -> int: x.read()\n",
        "let ordered = sorted([Leaf()], key: score, reverse: true)\n",
        "ordered[0].read()\n",
        "for leaf in reversed(ordered) { leaf.read() }\n",
    );
    let uri = c.open(&root.path().join("sorting.u"), source);
    includes(&mut c, &uri, source, "ordered[0].§read", "read");
    includes(&mut c, &uri, source, "leaf.§read", "read");
    for (marker, position) in [("key: §score", 1), ("reverse: §true", 2)] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        assert_eq!(help["activeParameter"], position, "{help}");
        let signature = &help["signatures"][0]["label"];
        assert!(
            signature.as_str().is_some_and(
                |s| s.contains(", /, *, key: fn(T) -> any = ..., reverse: bool = false")
            ),
            "{signature}"
        );
    }
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "[Leaf()], §key:"),
    );
    assert!(labels(&items).contains(&"key:") && labels(&items).contains(&"reverse:"));
    assert!(!labels(&items).contains(&"items:"));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let shadowed = "fn sorted(custom: int) -> int: custom\nsorted(1)\n";
    c.change(&uri, shadowed, 2);
    let help = c.call(
        "textDocument/signatureHelp",
        spot(&uri, shadowed, "sorted(§1"),
    );
    assert_eq!(
        help["signatures"][0]["parameters"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    c.finish();
}

#[test]
fn array_ordering_exposes_bound_key_signatures_and_bundled_examples() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = r#"class Row { fn score() -> int: 1 }
let rows = [Row()]
rows.sort(key: |row| row.score(), reverse: true)
let view = rows.as_sorted(key: |item| item.score())
let order = rows.to_sorted
let nested = order(reverse: false, key: |other| other.score())
let ready = rows.is_sorted(key: |entry| entry.score(), reverse: true)
let in_order = rows.is_sorted
let checked = in_order(reverse: true, key: |r| r.score())
let numeric = [1, 2.5].is_sorted(reverse: false)
let nested_order = [[1], [2]].is_sorted(key: len)
let variants = [rows.as_sorted, rows.to_sorted]
let selected = variants[0]
let from_list = selected(key: |cell| cell.score())
view[0].score()
nested.to_reversed()[0].score()
let data = {"r": Row()}
data.get_or_insert("x", Row()).score()
data.to_items()[0][1].score()
rows.get_option(0).unwrap_or(Row()).score()
let absent = rows.get_option(0).and_then(|x| None)
let status: Result<Row, str> = Err("empty")
let failed = status.and_then(|x| Err("missing"))
let saved = status.or_else(|msg| Ok(Row()))
let mapped = status.map_err(|msg| msg.len())
class Custom { fn sort(value: int) -> int: value }
Custom().sort(value: 1)
"#;
    let uri = c.open(&root.path().join("array_sort.u"), source);
    for marker in [
        "row.§score",
        "item.§score",
        "other.§score",
        "entry.§score",
        "cell.§score",
        "view[0].§score",
        "to_reversed()[0].§score",
        "get_or_insert(\"x\", Row()).§score",
        "to_items()[0][1].§score",
        "unwrap_or(Row()).§score",
    ] {
        includes(&mut c, &uri, source, marker, "score");
    }
    for (marker, expected) in [
        ("rows.sort(key: §|row", "key: fn(Row) -> any"),
        ("row.score(), reverse: §true", "reverse: bool = false"),
        ("order(reverse: §false", "reverse: bool = false"),
        ("false, key: §|other", "key: fn(Row) -> any"),
        ("is_sorted(key: §|entry", "key: fn(Row) -> any"),
        ("entry.score(), rev§erse", "reverse: bool = false"),
        ("in_order(rev§erse", "reverse: bool = false"),
        ("true, key: §|r", "key: fn(Row) -> any"),
        ("is_sorted(key: §len", "key: fn([int]) -> any"),
        ("selected(key: §|cell", "key: fn(Row) -> any"),
        ("Custom().sort(value: §1", "value: int"),
    ] {
        assert_eq!(active_label(&mut c, &uri, source, marker), expected);
    }
    includes(&mut c, &uri, source, "rows.sort(§key", "reverse:");
    includes(&mut c, &uri, source, "order(reverse: false, §key", "key:");
    includes(&mut c, &uri, source, "selected(§key", "reverse:");
    includes(&mut c, &uri, source, "in_order(§reverse", "key:");
    for (marker, expected) in [
        ("let vi§ew =", "view: [Row]"),
        (
            "let ord§er =",
            "fn toSorted(*, key: fn(Row) -> any, reverse: bool = false) -> [Row]",
        ),
        ("let re§ady =", "ready: bool"),
        ("let ch§ecked =", "checked: bool"),
        (
            "rows.is_so§rted(",
            "fn isSorted(*, key: fn(Row) -> any, reverse: bool = false) -> bool",
        ),
        (
            "[1, 2.5].is_so§rted(",
            "fn isSorted(*, key: fn(int | float) -> any = ..., reverse: bool = false) -> bool",
        ),
        ("let ab§sent =", "absent: Option<any>"),
        ("let fa§iled =", "failed: Result<any, str>"),
        ("let sa§ved =", "saved: Result<Row, any>"),
        ("let ma§pped =", "mapped: Result<Row, int>"),
        (
            "rows.so§rt(",
            "fn sort(*, key: fn(Row) -> any, reverse: bool = false) -> ()",
        ),
        ("|it§em|", "item: Row"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{marker}: {hover}"
        );
    }
    let items = c.call("textDocument/completion", spot(&uri, source, "rows.§sort("));
    for method in [
        "sort",
        "asSorted",
        "toSorted",
        "isSorted",
        "isEmpty",
        "shallowCopy",
        "deepCopy",
    ] {
        assert!(labels(&items).contains(&method), "{method}");
    }
    for legacy in [
        "as_sorted",
        "to_sorted",
        "is_sorted",
        "is_empty",
        "shallow_copy",
        "deep_copy",
    ] {
        assert!(!labels(&items).contains(&legacy), "{legacy}");
    }
    let sort = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "sort")
        .unwrap();
    let resolved = c.call("completionItem/resolve", sort.clone());
    let hover = c.call("textDocument/hover", spot(&uri, source, "rows.s§ort("));
    assert_eq!(resolved["documentation"], hover["contents"]);
    let docs = hover["contents"]["value"].as_str().unwrap();
    assert!(docs.contains("# Examples\n```u\n"), "{docs}");
    assert!(!docs.contains("@effect") && !docs.contains("## "), "{docs}");
    let help = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "rows.sort(§key"),
    );
    assert_eq!(help["signatures"][0]["documentation"]["kind"], "markdown");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn collection_views_keep_native_types_in_bound_methods_and_chained_places() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = r#"class Row { fn score() -> int: 1 }
let rows: [Row] = [Row()]
let order = rows.as_sorted
let view = order(key: |row| row.score())
view[0] = Row()
let reverse = view.as_reversed
let table: dict<str, Row> = {"x": Row()}
let values = table.as_values
let pairs = table.as_items
let entries = pairs()
let (key, value) = entries[0]
let chained = values().as_reversed().as_sorted(key: |it| it.score())
let slot = &chained[0]
slot.score()
reverse()[0].score()
entries[0][1].score()
value.score()
"#;
    let uri = c.open(&root.path().join("views.u"), source);
    for (marker, expected) in [
        (
            "let or§der",
            "fn asSorted(*, key: fn(Row) -> any, reverse: bool = false) -> [Row]",
        ),
        ("let vi§ew", "view: [Row]"),
        ("let rev§erse", "fn asReversed() -> [Row]"),
        ("let val§ues", "fn asValues() -> [Row]"),
        ("let pa§irs", "fn asItems() -> [(str, Row)]"),
        ("let ent§ries", "entries: [(str, Row)]"),
        ("(ke§y, value)", "key: str"),
        ("key, va§lue)", "value: Row"),
        ("let cha§ined", "chained: [Row]"),
        ("let sl§ot", "slot: &Row"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{marker}: {hover}"
        );
    }
    for marker in [
        "slot.§score()",
        "reverse()[0].§score()",
        "entries[0][1].§score()",
        "value.§score()",
        "|it| it.§score()",
    ] {
        includes(&mut c, &uri, source, marker, "score");
        assert_eq!(definition(&mut c, &uri, source, marker), range(0, 15, 20));
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.change(
        &uri,
        "let counts: dict<str, int> = {\"x\": 1}\ncounts.as_values()[0] = \"x\"\n",
        2,
    );
    c.sync(&uri);
    let diagnostics = c.diagnostics(&uri);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        diagnostics[0]["message"],
        "expected type int, found type str"
    );
    assert_eq!(diagnostics[0]["range"], range(1, 24, 27));
    c.finish();
}

#[test]
fn semantic_tokens_leave_doc_markers_and_tags_to_the_grammar() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = "##! Module\n  ## Summary\n  ## @effect Reads\n# note\nlet n = 1 ## inline\n";
    let uri = c.open(&root.path().join("colors.u"), source);
    let tokens = c.call("textDocument/semanticTokens/full", at(&uri, 0, 0));
    assert_eq!(&tokens["data"].as_array().unwrap()[..5], &[3, 0, 6, 17, 0]);
    let mut p = at(&uri, 2, 6);
    p["range"] = range(2, 6, 10);
    assert_eq!(
        c.call("textDocument/semanticTokens/range", p.clone())["data"],
        json!([])
    );
    p["range"] = range(4, 10, 19);
    assert_eq!(
        c.call("textDocument/semanticTokens/range", p)["data"],
        json!([4, 10, 9, 17, 0])
    );
    c.finish();
}

#[test]
fn bridge_module_and_member_docs_render_only_bundled_markdown() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("local.u"),
        "##! [link](command:example)\npub fn read() -> int: 1\n",
    )
    .unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = "use python\nuse local\nlet math = python.import_module(\"math\")\nlocal.read()\n";
    let uri = c.open(&root.path().join("bridge.u"), source);
    for (marker, expected) in [
        ("use py§thon", "Bridge to CPython"),
        ("= py§thon.", "Bridge to CPython"),
        ("= python.im§port", "# Examples\n```u\nuse python"),
        ("use loc§al", "```text\n[link](command:example)\n```"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{marker}: {hover}"
        );
    }
    let help = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "import_module(§\"math"),
    );
    assert_eq!(help["signatures"][0]["documentation"]["kind"], "markdown");
    c.finish();
}

#[test]
fn explicit_doc_links_to_python_follow_the_module_without_importing_it() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let bridge = "u://stdlib/python/python.ui";
    let text = c.call("u/virtualDocument", json!({"uri":bridge}));
    let line = text
        .as_str()
        .unwrap()
        .lines()
        .position(|s| s == "module python")
        .unwrap() as u32;
    let expected = json!([{"uri":bridge, "range":range(line, 7, 13)}]);
    let docs = "##! @see python, python.importModule\n";
    let plain = format!("{docs}pub fn example() -> int: 1\n");
    let uri = c.open(&root.path().join("bridge.u"), &plain);
    let here = spot(&uri, docs, "@see py§thon");
    for method in ["textDocument/definition", "textDocument/declaration"] {
        assert_eq!(c.call(method, here.clone()), expected);
    }
    let hover = c.call("textDocument/hover", here.clone());
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("module python") && s.contains("Bridge to CPython"))
    );
    let links = c.call("textDocument/documentLink", here.clone());
    assert_eq!(links[0]["target"], format!("{bridge}#L{},8", line + 1));
    assert_eq!(c.sync(&uri).as_array().unwrap().len(), 1);
    assert!(c.call("textDocument/references", here.clone()).is_null());

    let imported = format!("{docs}use python\nlet math = python.import_module(\"math\")\n");
    c.change(&uri, &imported, 2);
    assert_eq!(c.call("textDocument/definition", here), expected);
    let at = |s| spot(&uri, &imported, s);
    let import = c.call("textDocument/definition", at("use py§thon"));
    assert_eq!(import, json!([{"uri":bridge, "range":range(0, 0, 0)}]));
    assert_eq!(
        c.call("textDocument/definition", at("= python.im§port")),
        c.call("textDocument/definition", at(", python.im§port"))
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));

    let shadowed = format!("{docs}pub fn python() -> int: 1\n");
    c.change(&uri, &shadowed, 3);
    assert_eq!(
        definition(&mut c, &uri, &shadowed, "@see py§thon"),
        range(1, 7, 13)
    );
    let member = spot(&uri, &shadowed, ", python.im§port");
    assert!(c.call("textDocument/definition", member).is_null());
    c.finish();
}

#[test]
fn explicit_doc_links_navigate_without_entering_code_references() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "##! Geometry 📐\r\n",
        "##! @see helper, Point.measure, Array.sort, measure, Point::measure(), Array::sort\r\n",
        "pub fn helper() -> int: 3\r\n",
        "# @see helper\r\n",
        "## Read a value.\r\n",
        "## ```u\r\n",
        "## @alias helper\r\n",
        "## ```\r\n",
        "## @see helper, missing, command:hello\r\n",
        "## @alias Point.measure\r\n",
        "pub fn read() -> int: helper()\r\n",
        "pub class Point {\r\n",
        "    ## @see measure\r\n",
        "    fn first() -> int: 1\r\n",
        "    fn measure() -> int: 2\r\n",
        "}\r\n",
        "pub fn measure() -> int: 1\r\n",
        "let text = \"\"\"\r\n## @see helper\r\n\"\"\"\r\n",
    );
    let uri = c.open(&root.path().join("docs #1.u"), source);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let here = |marker| spot(&uri, source, marker);
    let links = c.call("textDocument/documentLink", at(&uri, 0, 0));
    assert_eq!(links.as_array().unwrap().len(), 9, "{links}");
    assert_eq!(links[0]["range"], range(1, 9, 15));
    assert_eq!(links[0]["target"], format!("{uri}#L3,8"));
    for marker in ["##! @see hel§per", "## @see hel§per, missing"] {
        assert_eq!(definition(&mut c, &uri, source, marker), range(2, 7, 13));
    }
    for marker in [
        "Point.me§asure, Array",
        "Point::me§asure()",
        "@alias P§oint",
        "@see mea§sure",
    ] {
        assert_eq!(definition(&mut c, &uri, source, marker), range(14, 7, 14));
    }
    assert_eq!(
        definition(&mut c, &uri, source, "sort, mea§sure"),
        range(16, 7, 14)
    );
    let core = c.call("textDocument/definition", here("Array.so§rt"));
    assert_eq!(
        c.call("textDocument/definition", here("Array::so§rt")),
        core
    );
    assert_eq!(core[0]["uri"], "u://stdlib/core/array.u");
    let target = &links[2]["target"];
    let text = c.call("u/virtualDocument", json!({"uri":target}));
    let text = text.as_str().unwrap();
    let method = spot(core[0]["uri"].as_str().unwrap(), text, "fn §sort()");
    assert_eq!(core[0]["range"]["start"], method["position"]);
    let hover = c.call("textDocument/hover", here("Array.s§ort"));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Sorts this array")
    );
    for marker in [
        "# @see hel§per\r\n## Read",
        "@alias hel§per",
        "hel§per\r\n\"\"\"",
        "@see helper, mis§sing",
        "comm§and:hello",
    ] {
        assert!(
            c.call("textDocument/definition", here(marker)).is_null(),
            "{marker}"
        );
    }
    for method in ["textDocument/prepareRename", "textDocument/references"] {
        assert!(c.call(method, here("##! @see hel§per")).is_null());
    }
    let mut rename = here("fn hel§per()");
    rename["newName"] = json!("number");
    let edits = c.call("textDocument/rename", rename);
    assert_eq!(
        edits["changes"][&uri].as_array().unwrap().len(),
        2,
        "{edits}"
    );
    c.finish();
}

#[test]
fn declaration_comments_follow_decorators_and_keep_workspace_markdown_inert() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = r#"fn tag(value: int) -> fn(fn(int)->int) -> fn(int)->int: |f| f
## First line.
##
## [link](command:example)
## ```u
## example(1)
## ```
## @see other
@tag(
    1
)
pub fn example(value: int) -> int: value
# A legacy comment.
fn old() -> int: 0
let n = example(1) + old()
"#;
    let uri = c.open(&root.path().join("comments.u"), source);
    let hover = c.call("textDocument/hover", spot(&uri, source, "n = ex§ample"));
    let docs = hover["contents"]["value"].as_str().unwrap();
    assert!(
        docs.contains("```text\nFirst line.\n\n[link](command:example)"),
        "{docs}"
    );
    assert_eq!(docs.matches("```").count(), 4, "{docs}");
    assert!(!docs.contains("@see"), "{docs}");
    let old = c.call("textDocument/hover", spot(&uri, source, "+ ol§d"));
    assert!(
        old["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("A legacy comment.")
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn shifts_floor_division_and_bitwise_protocols_preserve_operand_types_and_operator_ranges() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "let floor = 17 // 4\n",
        "let mixed = 11 // 2.0\n",
        "let mask = ~7\n",
        "let shifted = (1 << 3) ^ 2\n",
        "shifted >>= 1\n",
        "shifted <<= 2\n",
        "let bit = true & false | true\n",
        "class Score { fn read() -> int: 1 }\n",
        "class Flags {}\n",
        "impl BitOr<int, Score> for Flags { fn bitor(other: int) -> Score: Score() }\n",
        "impl Invert<Score> for Flags { fn invert() -> Score: Score() }\n",
        "(Flags() | 4).read()\n",
        "(~Flags()).read()\n",
        "let sum = 3 + 4\n",
        "let text = \"a\" + \"b\"\n",
        "let repeat = 2 * \"a\"\n",
        "let exists = 1 in [1, 2]\n",
        "let missing = \"b\" not in {\"a\": 1}\n",
        "Flags().bitOr(4)\n",
        "impl BitAnd<int, Score> for Flags { fn bitAnd(other: int) -> Score: Score() }\n",
        "Flags().bitand(3)\n",
    );
    let uri = c.open(&root.path().join("ops.u"), source);
    for (name, ty) in [
        ("floor", "int"),
        ("mixed", "float"),
        ("mask", "int"),
        ("shifted", "int"),
        ("bit", "bool"),
    ] {
        let hover = c.call(
            "textDocument/hover",
            spot(&uri, source, &format!("let §{name} =")),
        );
        let expected = format!("let {name}: {ty}");
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(&expected)),
            "{expected}: {hover}"
        );
    }
    for marker in ["Flags() | 4).§read", "~Flags()).§read"] {
        includes(&mut c, &uri, source, marker, "read");
    }
    for (marker, docs) in [
        ("17 §//", "Computes the quotient rounded down."),
        ("11 §//", "fn floorDiv(other: float, /) -> float"),
        ("§~7", "Flips all the bits"),
        ("1 <§< 3", "Shifts the bits left"),
        (">§>=", "Shifts the bits right"),
        ("3 §+ 4", "Returns the sum"),
        ("\"a\" §+", "Concatenates two strings."),
        ("1 §in [1", "fn contains("),
        ("\"b\" §not", "fn containsKey("),
        ("not §in", "fn containsKey("),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(docs)),
            "{marker}: {hover}"
        );
        if marker == ">§>=" {
            assert_eq!(hover["range"], range(4, 8, 11));
        }
    }
    assert_eq!(
        definition(&mut c, &uri, source, "Flags() §| 4"),
        definition(&mut c, &uri, source, "fn bit§or")
    );
    assert_eq!(
        definition(&mut c, &uri, source, "Flags().bit§Or"),
        definition(&mut c, &uri, source, "fn bit§or")
    );
    assert_eq!(
        definition(&mut c, &uri, source, "Flags().bit§and"),
        definition(&mut c, &uri, source, "fn bit§And")
    );
    let methods = c.call(
        "textDocument/completion",
        spot(&uri, source, "Flags().§bitOr"),
    );
    for (old, canonical) in [("bitor", "bitOr"), ("bitand", "bitAnd")] {
        assert!(
            labels(&methods).contains(&canonical) && !labels(&methods).contains(&old),
            "{canonical}"
        );
    }
    assert!(
        c.call("textDocument/hover", spot(&uri, source, "2 §*"))
            .is_null()
    );
    for (marker, width) in [
        ("17 §//", 2),
        ("§~7", 1),
        ("1 §<< 3", 2),
        ("§^ 2", 1),
        ("§>>=", 3),
        ("§<<=", 3),
        (">§>=", 2),
    ] {
        let mut p = spot(&uri, source, marker);
        let line = p["position"]["line"].as_u64().unwrap() as u32;
        let col = p["position"]["character"].as_u64().unwrap() as u32;
        p["range"] = range(line, col, col + width);
        let data = c.call("textDocument/semanticTokens/range", p);
        assert_eq!(data["data"], json!([line, col, width, 20, 0]), "{marker}");
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn inspected_bitwise_operators_use_forward_and_reflected_result_annotations() {
    let root = tempfile::tempdir().unwrap();
    let mut module = String::from(
        "class Score:\n    def read(self) -> int: return 1\nclass Flags:\n    def __invert__(self) -> Score: ...\n",
    );
    let mut expressions = vec!["~bits".to_owned()];
    for (op, name) in [
        ("//", "floordiv"),
        ("&", "and"),
        ("|", "or"),
        ("^", "xor"),
        ("<<", "lshift"),
        (">>", "rshift"),
    ] {
        for prefix in ["", "r"] {
            module.push_str(&format!(
                "    def __{prefix}{name}__(self, other: int) -> Score: ...\n"
            ));
        }
        expressions.push(format!("bits {op} 3"));
        expressions.push(format!("4 {op} bits"));
    }
    fs::write(root.path().join("masks.py"), module).unwrap();
    let mut source = String::from("use masks\nlet bits = masks.Flags()\n");
    for expr in &expressions {
        source.push_str(&format!("({expr}).read()\n"));
    }
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("foreign_ops.u"), &source);
    assert_eq!(c.inspect("masks")["errors"], json!([]));
    for expr in &expressions {
        includes(&mut c, &uri, &source, &format!("({expr}).§read"), "read");
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn array_extend_accepts_iterables_and_keeps_the_receiver_item_type() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Leaf { fn read() -> int: 1 }\n",
        "let rows = [Leaf()]\n",
        "let done = rows.extend(Leaf() for n in range(2))\n",
        "let feed = rows.extend\n",
        "feed(iter(rows))\n",
        "let chars = [\"x\"]\n",
        "chars.extend(\"abc\")\n",
        "let ints = [0]\n",
        "ints.extend(range(3))\n",
        "rows[1].read()\n",
        "class Other { fn extend(count: int) -> int: count }\n",
        "Other().extend(count: 3)\n",
    );
    let uri = c.open(&root.path().join("extend.u"), text);
    for (marker, item) in [
        ("extend(§Leaf", "Leaf"),
        ("feed(§iter", "Leaf"),
        ("extend(§\"abc\"", "str"),
        ("extend(§range", "int"),
    ] {
        let position = spot(&uri, text, marker);
        let help = c.call("textDocument/signatureHelp", position.clone());
        assert_eq!(
            help["signatures"][0]["label"],
            format!("fn extend(items: Iterable<{item}>, /) -> ()"),
            "{marker}: {help}"
        );
        assert_eq!(
            active_label(&mut c, &uri, text, marker),
            format!("items: Iterable<{item}>")
        );
        let choices = c.call("textDocument/completion", position);
        assert!(!labels(&choices).contains(&"items:"), "{marker}");
    }
    for (marker, expected) in [
        ("let do§ne", "done: ()"),
        (
            "rows.ex§tend(Leaf",
            "fn extend(items: Iterable<Leaf>, /) -> ()",
        ),
        ("let fe§ed", "Iterable<Leaf>"),
        ("ro§ws[1]", "rows: [Leaf]"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, text, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{marker}: {hover}"
        );
    }
    includes(&mut c, &uri, text, "rows[1].§read", "read");
    includes(&mut c, &uri, text, "Other().extend(§count", "count:");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = format!("{text}rows.extend(");
    c.change(&uri, &partial, 2);
    assert_eq!(
        active_label(&mut c, &uri, &partial, "\nrows.extend(§"),
        "items: Iterable<Leaf>"
    );
    for (i, bad) in [
        "rows.extend(42)",
        "rows.extend([1, 2])",
        "rows.extend(items: rows)",
    ]
    .iter()
    .enumerate()
    {
        let edited = format!("{text}{bad}\n");
        c.change(&uri, &edited, i as u32 + 3);
        c.sync(&uri);
        let problems = c.diagnostics(&uri);
        assert!(
            problems
                .iter()
                .any(|d| d["source"] == "u" && d["range"]["start"]["line"] == text.lines().count()),
            "{bad}: {problems:?}"
        );
    }
    c.finish();
}

#[test]
fn dictionary_updates_and_defaults_preserve_method_signatures_through_aliases() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Leaf { fn read() -> int: 1 }\n",
        "const d = {\"old\": Leaf()}\n",
        "d.update([(\"new\", Leaf())])\n",
        "let insert = d.setdefault\n",
        "let item = insert(\"first\", Leaf())\n",
        "item.read()\n",
        "let merge = d.update\n",
        "merge({\"add\": Leaf()})\n",
        "d.clear()\n",
        "class Other { fn update(count:int)->int: count }\n",
        "Other().update(count: 2)\n",
    );
    let uri = c.open(&root.path().join("mutations.u"), text);
    includes(&mut c, &uri, text, "item.§read", "read");
    let methods = c.call("textDocument/completion", spot(&uri, text, "d.§update("));
    for name in ["getOrInsert", "update", "clear"] {
        assert!(labels(&methods).contains(&name), "{name}: {methods}");
    }
    for (marker, expected) in [
        ("d.update(§[", "items: Iterable<(str,Leaf)>"),
        ("insert(§\"first", "key: str"),
        ("\"first\", §Leaf()", "default: Leaf"),
        ("merge(§{", "items: Iterable<(str,Leaf)>"),
        ("count: §2", "count: int"),
    ] {
        assert_eq!(active_label(&mut c, &uri, text, marker), expected);
    }
    let help = c.call("textDocument/signatureHelp", spot(&uri, text, "d.clear(§)"));
    assert_eq!(help["signatures"][0]["parameters"], json!([]), "{help}");
    let params = c.call(
        "textDocument/completion",
        spot(&uri, text, "\"first\", §Leaf()"),
    );
    assert!(!labels(&params).contains(&"default:"), "{params}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn native_collection_methods_keep_types_across_multiline_postfix_chains() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Leaf { fn read() -> int: 5 }\n",
        "let rows = [Leaf()]\n",
        "rows.append(Leaf())\nrows.extend(\n    [Leaf()]\n)\n",
        "rows.reverse()\nlet found = rows.index(Leaf())\n",
        "let table = {\"left\": rows}\n",
        "let last = table\n    .values()\n    .remove(0)\n    .remove(0)\n",
        "last.read()\n",
        "for key, row in table.items() { key.len()\n row[0].read() }\n",
        "table.keys()[0].isEmpty()\n",
    );
    let uri = c.open(&root.path().join("collections.u"), source);
    for marker in ["last.§read()", "row[0].§read()"] {
        includes(&mut c, &uri, source, marker, "read");
    }
    includes(&mut c, &uri, source, "keys()[0].§isEmpty", "isEmpty");
    let array = c.call(
        "textDocument/completion",
        spot(&uri, source, "rows.§append"),
    );
    for name in ["append", "extend", "indexOf", "reverse", "clear", "iter"] {
        assert!(labels(&array).contains(&name), "{name}");
    }
    let append = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "append(§Leaf()"),
    );
    assert_eq!(
        append["signatures"][0]["parameters"][0]["label"], "element: Leaf",
        "{append}"
    );
    let extend = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "    §[Leaf()]"),
    );
    assert_eq!(
        extend["signatures"][0]["parameters"][0]["label"], "items: Iterable<Leaf>",
        "{extend}"
    );
    let suggest = c.call(
        "textDocument/completion",
        spot(&uri, source, "append(§Leaf()"),
    );
    assert!(!labels(&suggest).contains(&"element:"));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = format!(
        "{source}let later = table\n    .values()[0]\n    .remove(0) # access the leaf\n    ."
    );
    c.change(&uri, &partial, 2);
    includes(&mut c, &uri, &partial, "leaf\n    .§", "read");
    c.finish();
}

#[test]
fn ellipsis_is_one_operator_and_chains_through_the_inspected_subscript() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("axes.py"),
        r#"
from typing import Self, overload
from types import EllipsisType
class Row:
    def read(self) -> int: return 1
class Grid:
    def fn(self, *, let: int) -> Self: return self
    @overload
    def __getitem__(self, key: int) -> int: ...
    @overload
    def __getitem__(self, key: tuple[EllipsisType, int]) -> Row: ...
    def __getitem__(self, key): return Row() if isinstance(key, tuple) else 0
"#,
    )
    .unwrap();
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let source = concat!(
        "use axes as a\nlet grid = a.Grid()\n",
        "    .fn(\n        let: 2\n    )\n",
        "let picked = grid[..., -1]\n",
        "picked.read()\n",
    );
    let uri = c.open(&root.path().join("index.u"), source);
    assert_eq!(c.inspect("axes")["errors"], json!([]));
    includes(&mut c, &uri, source, ".§fn(", "fn");
    includes(&mut c, &uri, source, "picked.§read", "read");
    let help = c.call("textDocument/signatureHelp", spot(&uri, source, "let: §2"));
    assert_eq!(help["activeParameter"], 0, "{help}");
    let def = c.call("textDocument/definition", spot(&uri, source, ".f§n("));
    assert_eq!(def[0]["uri"], file(&root.path().join("axes.py")));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = format!("{source}grid[..., -1]\n    .");
    c.change(&uri, &partial, 2);
    includes(&mut c, &uri, &partial, "-1]\n    .§", "read");
    c.finish();
}

#[test]
fn native_iteration_adapters_preserve_nested_items_and_named_start() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Red { fn red() -> int: 1 }\n",
        "class Blue { fn blue() -> int: 2 }\n",
        "let pairs = zip(iter([Red()]), [Blue()])\n",
        "for index, (a, b) in enumerate(pairs, start: 4) {\n",
        " a.red()\n b.blue()\n index.add(1)\n}\n",
        "let colors = [c for _, (name, c) in enumerate({\"left\": Red()}) if !name.isEmpty()]\n",
        "colors[0].red()\n",
        "for letter in iter(\"text\") { letter.len() }\n",
        "let cursor = enumerate(range(5), 2)\n",
        "cursor.next().isSome()\n",
    );
    let uri = c.open(&root.path().join("adapters.u"), source);
    for (marker, method) in [
        ("a.§red()", "red"),
        ("b.§blue()", "blue"),
        ("index.§add", "add"),
        ("name.§isEmpty", "isEmpty"),
        ("colors[0].§red", "red"),
        ("letter.§len", "len"),
        ("cursor.§next", "next"),
        ("next().§isSome", "isSome"),
    ] {
        includes(&mut c, &uri, source, marker, method);
    }
    for (marker, expected, slot) in [
        ("iter(§[Red()", "items: Iterable<T>", 0),
        ("[Red()]), §[Blue()", "right: Iterable<B>", 1),
        ("pairs, start: §4", "start: int", 1),
        ("range(5), §2", "start: int", 1),
    ] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        let active = help["activeSignature"].as_u64().unwrap() as usize;
        let label = &help["signatures"][active]["parameters"][slot as usize]["label"];
        assert_eq!(help["activeParameter"], slot, "{marker} {help}");
        assert!(
            label.as_str().unwrap().starts_with(expected),
            "{marker} {help}"
        );
    }
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "pairs, §start"),
    );
    assert!(labels(&items).contains(&"start:"));
    assert!(!labels(&items).contains(&"items:"));
    for (marker, label) in [
        ("let pa§irs =", "Iterator<(Red, Blue)>"),
        ("let cu§rsor =", "Iterator<(int, int)>"),
        ("let co§lors =", "[Red]"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"].as_str().unwrap().contains(label),
            "{marker} {hover}"
        );
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

fn active_label(c: &mut Client, uri: &str, text: &str, marker: &str) -> String {
    let help = c.call("textDocument/signatureHelp", spot(uri, text, marker));
    let active = help["activeSignature"].as_u64().unwrap_or_default() as usize;
    let slot = help["activeParameter"]
        .as_u64()
        .unwrap_or_else(|| panic!("{marker}: {help}")) as usize;
    let signature = &help["signatures"][active];
    assert_eq!(signature["activeParameter"], slot, "{marker}: {help}");
    signature["parameters"][slot]["label"]
        .as_str()
        .unwrap_or_else(|| panic!("{marker}: {help}"))
        .to_owned()
}

#[test]
fn batched_aliases_keep_the_row_type_and_keyword_only_option() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Sample { fn score()->int: 1 }\n",
        "let groups = batched\n",
        "let stream = groups([Sample()], n: 2, strict: false)\n",
        "for row in stream { row[0].score() }\n",
        "let other = batched(n: 3, items: range(7))\n",
        "fn local()->int { fn batched(k:int)->int:k; batched(5) }\n",
    );
    let uri = c.open(&root.path().join("batch.u"), text);
    for (marker, label) in [
        ("let st§ream", "Iterator<[Sample]>"),
        ("let ot§her", "Iterator<[int]>"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, text, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(label)),
            "{marker}: {hover}"
        );
    }
    includes(&mut c, &uri, text, "row[0].§score", "score");
    for (marker, label) in [
        ("groups(§[Sample", "items: Iterable<T>"),
        ("n: §2", "n: int"),
        ("strict: §false", "strict: bool = false"),
        ("items: §range", "items: Iterable<T>"),
        ("batched(§5", "k: int"),
    ] {
        assert_eq!(active_label(&mut c, &uri, text, marker), label);
    }
    let items = c.call(
        "textDocument/completion",
        spot(&uri, text, "[Sample()], §n:"),
    );
    assert!(labels(&items).contains(&"n:"), "{items}");
    assert!(labels(&items).contains(&"strict:"), "{items}");
    assert!(!labels(&items).contains(&"items:"), "{items}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn variadic_zip_retains_column_types_and_strict_is_keyword_only() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Red { fn red() -> int: 1 }\n",
        "class Blue { fn blue() -> int: 2 }\n",
        "let empty = zip()\n",
        "let one = zip([Red()])\n",
        "let triple = zip([Red()], \"ab\", [Blue()], strict: true)\n",
        "for left, name, last in triple { left.red()\n name.len()\n last.blue() }\n",
        "let combine = zip\n",
        "let many = combine(...([Red()], [Blue()]), [1], [\"s\"])\n",
        "for a, b, c, d in many { b.blue()\n d.len() }\n",
        "let sources = [[1, 2], [3]]\n",
        "let unknown = zip(...sources)\n",
    );
    let uri = c.open(&root.path().join("columns.u"), text);
    for (marker, label) in [
        ("let em§pty", "Iterator<()>"),
        ("let on§e", "Iterator<(Red,)>"),
        ("let tri§ple", "Iterator<(Red, str, Blue)>"),
        ("let ma§ny", "Iterator<(Red, Blue, int, str)>"),
        ("let un§known", "Iterator<any>"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, text, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(label)),
            "{marker}: {hover}"
        );
    }
    for (marker, member) in [
        ("left.§red", "red"),
        ("last.§blue", "blue"),
        ("name.§len", "len"),
        ("b.§blue", "blue"),
        ("d.§len", "len"),
    ] {
        includes(&mut c, &uri, text, marker, member);
    }
    for (marker, label) in [
        ("one = zip(§[Red", "items: Iterable<T>"),
        ("\"ab\", §[Blue", "third: Iterable<C>"),
        ("strict: §true", "strict: bool = false"),
        ("[1], §[\"s\"]", "*iterables: Iterable<any>"),
    ] {
        assert_eq!(active_label(&mut c, &uri, text, marker), label);
    }
    let items = c.call(
        "textDocument/completion",
        spot(&uri, text, "[Blue()], §strict"),
    );
    assert!(labels(&items).contains(&"strict:"), "{items}");
    assert!(
        !labels(&items)
            .iter()
            .any(|k| matches!(*k, "left:" | "right:" | "iterables:"))
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = "zip([1], [2], ";
    c.change(&uri, partial, 2);
    assert_eq!(
        active_label(&mut c, &uri, partial, "[2], §"),
        "third: Iterable<C>"
    );
    c.finish();
}

#[test]
fn extrema_use_original_values_and_offer_default_only_for_an_iterable() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Leaf { fn read() -> int: 7 }\n",
        "fn score(item: Leaf) -> int: item.read()\n",
        "let leaves = [Leaf()]\n",
        "let picked = min(leaves, key: score, default: Leaf())\n",
        "let highest = max(Leaf(), Leaf(), Leaf(), key: score)\n",
        "picked.read()\nhighest.read()\n",
        "let fallback = min([], default: \"empty\")\n",
        "let full = max([1], default: \"unused\")\n",
        "let numbers = [1]\n",
        "let either = min(numbers, default: \"none\")\n",
        "let numeric = max(1, 2.5)\n",
    );
    let uri = c.open(&root.path().join("extrema.u"), text);
    for marker in ["picked.§read", "highest.§read"] {
        includes(&mut c, &uri, text, marker, "read");
    }
    for (name, ty) in [
        ("fallback", "str"),
        ("full", "int"),
        ("either", "int | str"),
        ("numeric", "int | float"),
    ] {
        let hover = c.call(
            "textDocument/hover",
            spot(&uri, text, &format!("let §{name}")),
        );
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(&format!("let {name}: {ty}"))),
            "{name}: {hover}"
        );
    }
    for (marker, label) in [
        ("default: §Leaf()", "default: D"),
        ("Leaf(), Leaf(), §Leaf()", "*rest: T"),
        ("Leaf(), key: §score", "key: fn(T) -> any = ..."),
    ] {
        assert_eq!(active_label(&mut c, &uri, text, marker), label, "{marker}");
    }
    for (marker, default) in [("leaves, §key", true), ("Leaf(), §key", false)] {
        let list = c.call("textDocument/completion", spot(&uri, text, marker));
        let keys = labels(&list);
        assert!(keys.contains(&"key:"), "{keys:?}");
        assert_eq!(keys.contains(&"default:"), default, "{keys:?}");
        assert!(!keys.contains(&"items:") && !keys.contains(&"first:"));
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn print_and_string_methods_expose_their_real_defaults_and_labels() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "let words = \"a b\".split()\n",
        "let halves = \"a:b\".split(\":\", 1)\n",
        "let parts = \"c d\".split(maxsplit: 2, sep: ())\n",
        "let current = str::split(\"e f\", maxSplit: 3)\n",
        "let text = \" \".join(word for word in words)\n",
        "text.lower()\nwords[0].upper()\n",
        "print(words, text, sep: \" | \", end: \"!\", flush: true)\n",
        "print()\n",
    );
    let uri = c.open(&root.path().join("output.u"), text);
    for (marker, label) in [
        ("\"a b\".split(§)", "sep: str | () = ()"),
        ("\":\", §1", "maxSplit: int = -1"),
        ("maxsplit: §2", "maxSplit: int = -1"),
        ("maxSplit: §3", "maxSplit: int = -1"),
        ("sep: §()", "sep: str | () = ()"),
        ("join(§word", "parts: Iterable<str>"),
        ("words, §text", "*values: any"),
        ("sep: §\" | \"", "sep: str = \" \""),
        ("end: §\"!\"", "end: str = \"\\n\""),
        ("flush: §true", "flush: bool = false"),
    ] {
        assert_eq!(active_label(&mut c, &uri, text, marker), label, "{marker}");
    }
    for (marker, member) in [
        ("text.§lower", "toLowercase"),
        ("words[0].§upper", "toUppercase"),
    ] {
        includes(&mut c, &uri, text, marker, member);
    }
    let split = c.call(
        "textDocument/completion",
        spot(&uri, text, "\"a b\".split(§)"),
    );
    assert!(labels(&split).contains(&"sep:") && labels(&split).contains(&"maxSplit:"));
    assert!(!labels(&split).contains(&"maxsplit:"));
    let print = c.call("textDocument/completion", spot(&uri, text, "text, §sep:"));
    for label in ["sep:", "end:", "flush:"] {
        assert!(labels(&print).contains(&label));
    }
    for label in ["value:", "values:"] {
        assert!(!labels(&print).contains(&label));
    }
    let tail = c.call(
        "textDocument/completion",
        spot(&uri, text, "\"!\", §flush:"),
    );
    assert!(!labels(&tail).contains(&"sep:") && !labels(&tail).contains(&"end:"));
    let hover = c.call("textDocument/hover", spot(&uri, text, "pri§nt(words"));
    assert!(
        hover["contents"]["value"].as_str().is_some_and(
            |s| s.contains("*values: any, sep: str") && s.contains("flush: bool = false")
        ),
        "{hover}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let custom = concat!(
        "fn print(custom: int) -> int: custom\nfn zip(custom: int) -> int: custom\n",
        "fn min(custom: int) -> int: custom\nclass Split { fn split(custom: int) -> int: custom }\n",
        "print(1)\nzip(2)\nmin(3)\nSplit().split(4)\n"
    );
    c.change(&uri, custom, 2);
    for marker in ["print(§1", "zip(§2", "min(§3", "split(§4"] {
        assert_eq!(active_label(&mut c, &uri, custom, marker), "custom: int");
    }
    c.finish();
}

#[test]
fn prelude_overloads_follow_call_shape_and_respect_shadowing() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "range(5)\n",
        "range(5, step: 2)\n",
        "range(start: 2, end: 4)\n",
        "range(10, 0, -2)\n",
        "assert(true)\n",
        "assert(false, \"explanation\")\n",
    );
    let uri = c.open(&root.path().join("prelude.u"), source);
    for (marker, expected, slot) in [
        ("range(§5)", "end: int", 0),
        ("step: §2", "step: int", 1),
        ("end: §4", "end: int", 1),
        ("0, §-2", "step: int", 2),
        ("assert(§true", "condition: bool", 0),
        ("false, §\"explanation\"", "message: str", 1),
    ] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        let active = help["activeSignature"].as_u64().unwrap() as usize;
        assert_eq!(help["activeParameter"], slot, "{marker} {help}");
        let label = &help["signatures"][active]["parameters"][slot as usize]["label"];
        assert!(
            label.as_str().unwrap().starts_with(expected),
            "{marker} {help}"
        );
    }
    let choices = c.call(
        "textDocument/completion",
        spot(&uri, source, "false, §\"explanation\""),
    );
    assert!(!labels(&choices).contains(&"message:"));
    let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
    for (position, label) in [
        (pos(0, 6), "end:"),
        (pos(3, 6), "start:"),
        (pos(3, 13), "step:"),
    ] {
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["position"] == position && h["label"] == label),
            "{hints}"
        );
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let source = "fn range(custom: str) -> str: custom\nrange(\"user\")\n";
    c.change(&uri, source, 2);
    let help = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "range(§\"user\""),
    );
    assert_eq!(help["signatures"].as_array().unwrap().len(), 1, "{help}");
    assert_eq!(
        help["signatures"][0]["parameters"][0]["label"],
        "custom: str"
    );
    c.change(&uri, "range(0, 10, ", 3);
    let help = c.call("textDocument/signatureHelp", at(&uri, 0, 13));
    assert_eq!(help["activeParameter"], 2, "{help}");
    c.finish();
}

#[test]
fn incomplete_comprehension_retains_element_and_filter_completions() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let base = "class Leaf { fn read() -> int: 1 }\nlet rows = [Leaf()]\n";
    let mut source = format!("{base}let out = [entry. for entry in rows]\n");
    let uri = c.open(&root.path().join("typing.u"), &source);
    includes(&mut c, &uri, &source, "entry.§ for", "read");
    source = format!("{base}let out = [entry for entry in rows if entry.");
    c.change(&uri, &source, 2);
    includes(&mut c, &uri, &source, "if entry.§", "read");
    source = format!("{base}let out = [entry for entry in rows if entry.read() > 0]\nout[0].");
    c.change(&uri, &source, 3);
    includes(&mut c, &uri, &source, "out[0].§", "read");
    c.finish();
}

#[test]
fn nested_patterns_are_precise_scoped_and_renameable() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Red { fn red() -> int: 1 }\n",
        "class Blue { fn blue() -> int: 2 }\n",
        "let pair = (Red(), (Blue(), 1))\n",
        "const (left, (right, _)) = pair\n",
        "left.red()\nright.blue()\n",
        "for a, (b, _) in [pair] { a.red()\n b.blue() }\n",
        "let first, second = (left, right)\n",
        "second.blue()\n",
        "(first, second)[-1].blue()\n",
        "const (front, ...middle, (last, ...tail)) = (Red(), Blue(), Blue(), (Blue(), Red(), Red()))\n",
        "middle[0].blue()\nlast.blue()\ntail[0].red()\n",
        "for _, ...kept, back in [(1, Red(), Red(), Blue())] { kept[0].red()\n back.blue() }\n",
        "let scores = [chunk[0].blue() for _, ...chunk, end in [(1, Blue(), Blue(), 2)]]\n",
        "let _, ..._, rightmost = (Red(), 0, Blue())\nrightmost.blue()\n",
        "let _, ...empty, _ = (0, 1)\n",
        "let _, ...mixed, _ = (0, 1, \"a\", 2)\n",
        "let (start, ...paint, stop) = [Red(), Blue(), Blue(), Red()]\n",
        "start.red()\npaint[0].blue()\nstop.red()\n",
    );
    let uri = c.open(&root.path().join("patterns.u"), source);
    for (marker, name) in [
        ("left.§red()", "red"),
        ("right.§blue()", "blue"),
        ("a.§red()", "red"),
        ("b.§blue()", "blue"),
        ("second.§blue()", "blue"),
        ("[-1].§blue()", "blue"),
        ("middle[0].§blue()", "blue"),
        ("last.§blue()", "blue"),
        ("tail[0].§red()", "red"),
        ("kept[0].§red()", "red"),
        ("back.§blue()", "blue"),
        ("chunk[0].§blue()", "blue"),
        ("rightmost.§blue()", "blue"),
        ("start.§red()", "red"),
        ("paint[0].§blue()", "blue"),
        ("stop.§red()", "red"),
    ] {
        includes(&mut c, &uri, source, marker, name);
    }
    assert_eq!(
        definition(&mut c, &uri, source, "rig§ht.blue()"),
        range(3, 14, 19)
    );
    assert_eq!(
        definition(&mut c, &uri, source, "mid§dle[0]"),
        range(11, 17, 23)
    );
    let mut rest = spot(&uri, source, "...mid§dle,");
    rest["newName"] = json!("colors");
    let changes = c.call("textDocument/rename", rest);
    let edits = changes["changes"][&uri].as_array().unwrap();
    assert_eq!(edits.len(), 2);
    assert!(
        edits
            .iter()
            .any(|edit| edit["range"] == range(11, 17, 23) && edit["newText"] == "colors")
    );
    for (marker, ty) in [
        ("...em§pty,", "[any]"),
        ("...mi§xed,", "[int | str]"),
        ("...ta§il))", "[Red]"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(ty)),
            "{marker}: {hover}"
        );
    }
    let mut rename = spot(&uri, source, "b§.blue()");
    rename["newName"] = json!("inner");
    let edits = c.call("textDocument/rename", rename);
    assert_eq!(
        edits["changes"][&uri].as_array().unwrap().len(),
        2,
        "{edits}"
    );
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "§second.blue()"),
    );
    assert!(!labels(&items).iter().any(|n| matches!(*n, "a" | "b" | "_")));
    let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
    for (position, label) in [
        (pos(3, 11), ": Red"),
        (pos(3, 19), ": Blue"),
        (pos(6, 9), ": Blue"),
        (pos(11, 23), ": [Blue]"),
        (pos(11, 30), ": Blue"),
        (pos(11, 39), ": [Red]"),
    ] {
        assert!(
            hints
                .as_array()
                .unwrap()
                .iter()
                .any(|hint| hint["position"] == position && hint["label"] == label),
            "{position} {hints}"
        );
    }
    let symbols = c.sync(&uri);
    assert!(
        symbols
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "left" && s["kind"] == 14),
        "{symbols}"
    );
    assert!(!symbols.as_array().unwrap().iter().any(|s| s["name"] == "_"));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn rest_patterns_never_count_from_a_truncated_tuple_prefix() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let items = "0, ".repeat(70);
    let source = format!(
        "class Final {{ fn finish() -> int: 1 }}\nlet data = ({items}Final())\nlet ...prefix, end = data\nend.finish()\n"
    );
    let uri = c.open(&root.path().join("large-pattern.u"), &source);
    includes(&mut c, &uri, &source, "end.§finish", "finish");
    let hover = c.call("textDocument/hover", spot(&uri, &source, "...pre§fix"));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("[int]")),
        "{hover}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn comprehension_elements_filters_and_shadowed_iterables_have_distinct_scopes() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Sample { fn score() -> int: 2 }\n",
        "let item = [Sample()]\n",
        "let kept = [item for item in item if item.score() > 0]\n",
        "let rows = [[(Sample(), 3)]]\n",
        "let values = [x for row in rows for x, k in row if x.score() < k]\n",
        "kept[0].score()\nvalues[0].score()\n",
        "item[0].score()\n",
    );
    let uri = c.open(&root.path().join("comprehensions.u"), source);
    for marker in [
        "item.§score()",
        "x.§score()",
        "kept[0].§score",
        "values[0].§score",
        "item[0].§score",
    ] {
        includes(&mut c, &uri, source, marker, "score");
    }
    assert_eq!(
        definition(&mut c, &uri, source, "[i§tem for"),
        range(2, 21, 25)
    );
    assert_eq!(
        definition(&mut c, &uri, source, "in it§em if"),
        range(1, 4, 8)
    );
    assert_eq!(
        definition(&mut c, &uri, source, "in ro§w if"),
        range(4, 20, 23)
    );
    let mut rename = spot(&uri, source, "[it§em for");
    rename["newName"] = json!("sample");
    let changes = c.call("textDocument/rename", rename);
    let edits = changes["changes"][&uri].as_array().unwrap();
    assert_eq!(edits.len(), 3, "{changes}");
    assert!(
        edits
            .iter()
            .all(|e| e["range"]["start"]["line"] == 2 && e["range"] != range(2, 29, 33)),
        "{edits:?}"
    );
    let symbols = c.call("workspace/symbol", json!({"query":"row"}));
    assert!(
        !symbols
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "row")
    );
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "§item[0].score"),
    );
    assert!(
        !labels(&items)
            .iter()
            .any(|n| matches!(*n, "row" | "k" | "x"))
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn defaults_follow_earlier_parameters_receiver_and_explicit_arguments() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let source = concat!(
        "class Red { fn red() -> int: 1 }\n",
        "class Blue { fn blue() -> int: 2 }\n",
        "fn take(input: any, fallback: any = input) -> any: fallback\n",
        "class Factory {\n fn create() -> Red: Red()\n",
        " fn get(value: any = self.create()) -> any: value\n}\n",
        "let partial = take\nlet picked = take(Blue())\n",
        "picked.blue()\n",
        "take(Blue(), fallback: Red()).red()\n",
        "Factory().get().red()\n",
    );
    let uri = c.open(&root.path().join("defaults.u"), source);
    for marker in ["fallback: Red()).§red", "get().§red"] {
        includes(&mut c, &uri, source, marker, "red");
    }
    includes(&mut c, &uri, source, "picked.§blue()", "blue");
    assert_eq!(
        definition(&mut c, &uri, source, "any = in§put)"),
        range(2, 8, 13)
    );
    assert_eq!(
        definition(&mut c, &uri, source, "Blue(), fal§lback:"),
        range(2, 20, 28)
    );
    let signature = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "fallback: §Red()"),
    );
    assert_eq!(signature["activeParameter"], 1, "{signature}");
    assert_eq!(
        signature["signatures"][0]["parameters"][1]["label"],
        "fallback: any = input"
    );
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "partial = ta§ke"),
    );
    let snippet = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["label"] == "take")
        .unwrap();
    assert_eq!(snippet["insertText"], "take(${1:input})$0");
    let mut rename = spot(&uri, source, "in§put: any");
    rename["newName"] = json!("initial");
    let edits = c.call("textDocument/rename", rename);
    assert_eq!(
        edits["changes"][&uri].as_array().unwrap().len(),
        2,
        "{edits}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn spreads_bind_known_slots_without_inventing_positional_hints() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Color { fn red() -> int: 1 }\n",
        "fn choose(a: any, b: any, c: any = 0) -> any: b\n",
        "let args = (1, Color())\n",
        "choose(...args).red()\n",
        "choose(...(1, Color()), 2).red()\n",
        "choose(...:{\"b\": Color(), \"a\": 1}).red()\n",
    );
    let uri = c.open(&root.path().join("spread.u"), source);
    for marker in ["...args).§red", "()), 2).§red", "1}).§red"] {
        includes(&mut c, &uri, source, marker, "red");
    }
    let signature = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "Color()), §2"),
    );
    assert_eq!(signature["activeParameter"], 2, "{signature}");
    let items = c.call(
        "textDocument/completion",
        spot(&uri, source, "Color()), §2"),
    );
    assert!(labels(&items).contains(&"c:"), "{items}");
    assert!(!labels(&items).contains(&"b:"));
    let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
    let names: Vec<_> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter(|hint| hint["kind"] == 2)
        .collect();
    assert_eq!(names.len(), 1, "{hints}");
    assert_eq!(names[0]["label"], "c:");
    assert_eq!(
        names[0]["position"],
        spot(&uri, source, "Color()), §2")["position"]
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn compound_writes_and_loop_control_are_position_sensitive() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Red { fn red() -> int: 1 }\n",
        "class Blue { fn blue() -> int: 2 }\n",
        "impl Add<Red, Blue> for Red { fn add(other: Red) -> Blue: Blue() }\n",
        "let value: any = Red()\nvalue.red()\n",
        "value += Red()\nvalue.blue()\n",
        "for n in [1, 2] { if n == 1: continue\n break }\n",
    );
    let uri = c.open(&root.path().join("updates.u"), source);
    includes(&mut c, &uri, source, "value.§red()", "red");
    includes(&mut c, &uri, source, "value.§blue()", "blue");
    let highlights = c.call(
        "textDocument/documentHighlight",
        spot(&uri, source, "va§lue +="),
    );
    assert!(
        highlights
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["range"] == range(5, 0, 5) && h["kind"] == 3),
        "{highlights}"
    );
    let inside = c.call("textDocument/completion", spot(&uri, source, " §break }"));
    let outside = c.call(
        "textDocument/completion",
        spot(&uri, source, "§value.red()"),
    );
    for keyword in ["continue", "break"] {
        assert!(labels(&inside).contains(&keyword));
        assert!(!labels(&outside).contains(&keyword));
    }
    assert!(labels(&outside).contains(&"with"));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let nested = "for k in [1] { let labels = [x for x in [k]] }\n";
    c.change(&uri, nested, 2);
    let items = c.call("textDocument/completion", spot(&uri, nested, "[§x for"));
    assert!(
        !labels(&items)
            .iter()
            .any(|n| matches!(*n, "break" | "continue"))
    );
    c.finish();
}

#[test]
fn inspected_context_manager_keyword_labels_and_spread_safety() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("tools_local.py"),
        r#"
class Pixel:
    def shade(self) -> int: return 1
class Palette:
    def __iter__(self) -> "Iterator[Pixel]": return iter([Pixel(), Pixel(), Pixel()])
class Context:
    def __enter__(self) -> tuple[Pixel, int]: return Pixel(), 2
    def __exit__(self, *args): pass
def fn(*, let: int) -> Pixel: return Pixel()
"#,
    )
    .unwrap();
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let source = concat!(
        "use tools_local as t\n",
        "with t.Context() as (pixel, amount) { pixel.shade() }\n",
        "t.fn(let: 1).shade()\n",
        "let options = {\"let\": 2}\n",
        "t.fn(...:options).shade()\n",
        "t.fn(lett: 3)\n",
        "let head, ...colors, final = t.Palette()\n",
        "colors[0].shade()\nfinal.shade()\n",
        "with t.Context() as (...pixels, n) { pixels[0].shade() }\n",
    );
    let uri = c.open(&root.path().join("enter.u"), source);
    assert_eq!(c.inspect("tools_local")["errors"], json!([]));
    for marker in [
        "pixel.§shade()",
        "let: 1).§shade()",
        "options).§shade()",
        "colors[0].§shade()",
        "final.§shade()",
        "pixels[0].§shade()",
    ] {
        includes(&mut c, &uri, source, marker, "shade");
    }
    let warnings: Vec<_> = c
        .diagnostics(&uri)
        .into_iter()
        .filter(|d| d["source"] == "u-python")
        .collect();
    assert_eq!(warnings.len(), 1, "{:?}", c.diagnostics(&uri));
    assert_eq!(warnings[0]["range"], range(5, 5, 9));
    assert_eq!(warnings[0]["code"], "python.unknown-keyword");
    let items = c.call("textDocument/completion", spot(&uri, source, "fn(§let: 1"));
    assert!(labels(&items).contains(&"let:"), "{items}");
    let outer = c.call(
        "textDocument/completion",
        spot(&uri, source, "§t.fn(let: 1"),
    );
    assert!(!labels(&outer).contains(&"pixel"));
    let signature = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "fn(let: §1"),
    );
    assert_eq!(signature["activeParameter"], 0, "{signature}");
    c.finish();
}

#[test]
fn raw_prompts_keep_literal_text_inert_and_interpolation_fields_live() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let base = "class Model { fn read() -> int: 42 }\nlet model = Model()\n";
    let src = format!(
        "{base}{}",
        r###"let regex = r'\d+\w+'
let prompt = Fr'''quote "hello"
use hidden
# model.read()
{{model.read()}}
{model.read():02} {f'{model.read()}'}
'''
prompt.strip()
regex.replace('a', 'b')
"###
    );
    let uri = c.open(&root.path().join("prompts.u"), &src);
    for (marker, symbol) in [
        ("model.§read():02", "read"),
        ("f'{model.§read()", "read"),
        ("prompt.§strip", "toTrimmed"),
        ("regex.§replace", "toReplaced"),
    ] {
        includes(&mut c, &uri, &src, marker, symbol);
    }
    assert_eq!(
        definition(&mut c, &uri, &src, "{mo§del.read():02"),
        range(1, 4, 9)
    );
    for marker in ["{{model.§read", "use hid§den", "# model.§read"] {
        let items = c.call("textDocument/completion", spot(&uri, &src, marker));
        assert!(labels(&items).is_empty(), "{marker} {items}");
    }
    for (i, fragment) in [
        "f'🧪 {model.",
        "rf'''hello\n{model.",
        "FR\"\"\"{model.:02}\"\"\"",
        "F'''{f'{model.",
    ]
    .iter()
    .enumerate()
    {
        let edited = format!("{base}let prompt = {fragment}");
        c.change(&uri, &edited, i as u32 + 2);
        includes(&mut c, &uri, &edited, "{model.§", "read");
    }
    for (i, fragment) in [
        "'unfinished",
        "R'\\",
        "r'''lines",
        "f'''{model.read()}",
        "fr\"\"\"{{model}}",
    ]
    .iter()
    .enumerate()
    {
        let edited = format!("{base}let prompt = {fragment}\nuse hidden\n");
        c.change(&uri, &edited, i as u32 + 9);
        let status = c.call("u/pythonStatus", json!({"uri":uri}));
        for state in ["loaded", "available", "pending", "failed"] {
            assert_eq!(status[state], json!([]), "{fragment} {status}");
        }
        let items = c.call(
            "textDocument/completion",
            spot(&uri, &edited, "use hid§den"),
        );
        assert!(labels(&items).is_empty(), "{fragment} {items}");
    }
    c.finish();
}
