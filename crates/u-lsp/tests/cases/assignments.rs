//! Tuple reassignment must preserve identity while projecting all values
//! from the same pre-write state.
use super::flow::{includes, spot};
use super::*;

fn expect_hover(c: &mut Client, uri: &str, source: &str, marker: &str, expected: &str) {
    let hover = c.call("textDocument/hover", spot(uri, source, marker));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|text| text.contains(expected)),
        "{marker}: expected {expected} in {hover}"
    );
}

#[test]
fn assignment_projects_mixed_and_empty_rests_and_contextual_callbacks() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = format!(
        concat!(
            "class Leaf {{ fn read() -> int: 1 }}\n",
            "let rest: any = 0\nlet item: any = 0\n",
            "let callback: fn(Leaf) -> int = |old| 1\n",
            "_, ...rest, _ = 0, 1, \"two\", 3\n",
            "let mixed = rest\n",
            "_, ...rest, _ = 0, 1\n",
            "let empty = rest\n",
            "let row = ({}Leaf())\n",
            "..._, item = row\nitem.read()\n",
            "callback, _ = (|node| node.read(), 3)\n",
            "let readers: [fn(Leaf) -> int] = [callback]\n",
            "_, ...readers, _ = 1, |leaf| leaf.read(), 2\n"
        ),
        "0, ".repeat(66)
    );
    let uri = c.open(&root.path().join("projection.u"), &text);
    includes(&mut c, &uri, &text, "item.§read", "read");
    includes(&mut c, &uri, &text, "node.§read", "read");
    expect_hover(&mut c, &uri, &text, "let mi§xed", "mixed: [int | str]");
    expect_hover(&mut c, &uri, &text, "let em§pty", "empty: [any]");
    expect_hover(&mut c, &uri, &text, "|no§de|", "node: Leaf");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = text
        .replace("node.read()", "node.")
        .replace("leaf.read()", "leaf.");
    c.change(&uri, &partial, 2);
    includes(&mut c, &uri, &partial, "node.§", "read");
    includes(&mut c, &uri, &partial, "leaf.§", "read");
    c.finish();
}

#[test]
fn swaps_resolve_both_reads_before_writing_and_keep_lexical_identity() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Red { fn red() -> int: 1 }\n",
        "class Blue { fn blue() -> int: 2 }\n",
        "let left: any = Red()\n",
        "let right: any = Blue()\n",
        "let prior = left\n",
        "left, right = right, left\n",
        "left.blue()\nright.red()\nprior.red()\n",
        "(left, right) = right, left\n",
        "left.red()\nright.blue()\n",
    );
    let uri = c.open(&root.path().join("swap.u"), text);
    let at_marker = |marker| spot(&uri, text, marker);
    for (marker, expected) in [
        ("le§ft, right =", "left: Blue"),
        ("left, ri§ght =", "right: Red"),
        ("right = ri§ght, left", "right: Blue"),
        ("right, le§ft\nleft.blue", "left: Red"),
        ("right, left§\nleft.blue", "left: Red"),
        ("(le§ft, right)", "left: Red"),
        ("right, le§ft\nleft.red", "left: Blue"),
        ("le§ft.blue", "left: Blue"),
        ("ri§ght.red", "right: Red"),
    ] {
        expect_hover(&mut c, &uri, text, marker, expected);
    }
    for (marker, expected) in [
        ("left.§blue", "blue"),
        ("right.§red", "red"),
        ("prior.§red", "red"),
        ("left.§red", "red"),
        ("right.§blue", "blue"),
    ] {
        includes(&mut c, &uri, text, marker, expected);
    }
    for (marker, color) in [
        ("le§ft, right =", 1),
        ("right, le§ft\nleft.blue", 0),
        ("right, le§ft\nleft.red", 1),
    ] {
        let def = c.call("textDocument/definition", at_marker(marker));
        assert_eq!(def[0]["range"], range(2, 4, 8), "{marker}: {def}");
        let ty = c.call("textDocument/typeDefinition", at_marker(marker));
        assert_eq!(ty[0]["range"]["start"]["line"], color, "{marker}: {ty}");
    }
    let query = at_marker("le§ft, right =");
    let highlights = c.call("textDocument/documentHighlight", query.clone());
    let highlights = highlights.as_array().unwrap();
    assert_eq!(highlights.len(), 8, "{highlights:?}");
    for (span, kind) in [
        (range(2, 4, 8), 3),
        (range(5, 0, 4), 3),
        (range(5, 21, 25), 2),
        (range(9, 1, 5), 3),
        (range(9, 23, 27), 2),
    ] {
        assert!(
            highlights
                .iter()
                .any(|h| h["range"] == span && h["kind"] == kind),
            "{span}: {highlights:?}"
        );
    }
    let mut refs = query.clone();
    refs["context"] = json!({"includeDeclaration":false});
    let locations = c.call("textDocument/references", refs);
    assert_eq!(locations.as_array().unwrap().len(), 7, "{locations}");
    let mut edit = query.clone();
    edit["newName"] = json!("primary");
    let edits = c.call("textDocument/rename", edit.clone());
    let changes = edits["changes"][&uri].as_array().unwrap();
    assert_eq!(changes.len(), 8, "{edits}");
    assert!(changes.iter().all(|e| e["newText"] == "primary"));
    for conflict in ["right", "_"] {
        edit["newName"] = json!(conflict);
        assert!(c.call("textDocument/rename", edit.clone()).is_null());
    }
    let symbols = c.sync(&uri);
    assert_eq!(
        symbols
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["name"] == "left")
            .count(),
        1
    );
    let mut semantic = query;
    semantic["range"] = range(5, 0, 25);
    let colors = c.call("textDocument/semanticTokens/range", semantic);
    let tokens: Vec<_> = colors["data"]
        .as_array()
        .unwrap()
        .as_chunks::<5>()
        .0
        .iter()
        .filter(|t| t[3] == 8)
        .collect();
    assert_eq!(tokens.len(), 4, "{colors}");
    assert!(tokens.iter().all(|t| t[4] == 0), "{colors}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn inspected_swaps_rebind_methods_and_do_not_leak_stale_metadata_after_edits() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("palette.pyi"),
        r#"
from typing import Iterator
class Red:
    def red(self, count: int = ...) -> int: ...
class Blue:
    def blue(self, *, depth: int = ...) -> int: ...
def pair() -> tuple[Red, Blue]: ...
def stream() -> Iterator[Red]: ...
def unknown(): ...
"#,
    )
    .unwrap();
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let text = concat!(
        "use palette as p\n",
        "let first: any = p.Red()\n",
        "let second: any = p.Blue()\n",
        "first, second = second, first\n",
        "first.blue(depth: 1)\n",
        "second.red(count: 2)\n",
        "(first, second) = p.pair()\n",
        "first.red()\nsecond.blue()\n",
        "first, ...second = p.stream()\n",
        "second[0].red()\n",
        "first, second = p.unknown(), p.Blue()\n",
        "first.opaque()\n",
    );
    let uri = c.open(&root.path().join("pycolors.u"), text);
    assert_eq!(c.inspect("palette")["errors"], json!([]));
    for (marker, expected) in [
        ("first.§blue", "blue"),
        ("second.§red", "red"),
        ("first.§red", "red"),
        ("second.§blue", "blue"),
        ("second[0].§red", "red"),
        ("first.blue(§depth", "depth:"),
        ("second.red(§count", "count:"),
    ] {
        includes(&mut c, &uri, text, marker, expected);
    }
    expect_hover(&mut c, &uri, text, "...sec§ond =", "second: [Red]");
    let first = c.call(
        "textDocument/typeDefinition",
        spot(&uri, text, "fi§rst.blue"),
    );
    let original = c.call(
        "textDocument/typeDefinition",
        spot(&uri, text, "let sec§ond:"),
    );
    assert_eq!(first, original);
    assert!(
        first[0]["uri"].as_str().unwrap().ends_with("palette.pyi"),
        "{first}"
    );
    let unknown = c.call(
        "textDocument/typeDefinition",
        spot(&uri, text, "fir§st.opaque"),
    );
    assert!(unknown.as_array().unwrap().is_empty(), "{unknown}");
    expect_hover(&mut c, &uri, text, "fir§st.opaque", "first: any");
    let labels_now = c.call("textDocument/completion", spot(&uri, text, "first.§opaque"));
    assert!(
        !labels(&labels_now)
            .iter()
            .any(|n| matches!(*n, "red" | "blue")),
        "{labels_now}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let swapped = text.split_once("first.blue").unwrap().0;
    let initial = swapped.split_once("first, second").unwrap().0;
    for (version, declarations, expected, hidden) in [
        (2, swapped, "blue", "red"),
        (3, initial, "red", "blue"),
        (4, swapped, "blue", "red"),
    ] {
        let partial = format!("{declarations}first.");
        c.change(&uri, &partial, version);
        let items = c.call("textDocument/completion", spot(&uri, &partial, "first.§"));
        assert!(
            labels(&items).contains(&expected) && !labels(&items).contains(&hidden),
            "{version}: {items}"
        );
    }
    c.finish();
}

#[test]
fn invalid_tuple_targets_produce_precise_diagnostics_without_new_declarations() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let prefix = "let left: any = \"before\"\nconst frozen = 2\nlet number = 3\n";
    let uri = c.open(&root.path().join("invalid.u"), prefix);
    for (i, (assignment, expected, target)) in [
        ("left, missing = 1, 2", "unknown variable", "missing"),
        ("left, frozen = 1, 2", "constant binding", "frozen"),
        ("left, number = 1, \"two\"", "expected type int", "number"),
        ("left, left = 1, 2", "duplicate binding", "left"),
        ("left, number = (1,)", "unpacking expects", "left, number"),
    ]
    .iter()
    .enumerate()
    {
        let text = format!("{prefix}{assignment}\nlet after = left\n");
        c.change(&uri, &text, i as u32 + 2);
        let symbols = c.sync(&uri);
        let issues = c.diagnostics(&uri);
        let problem = issues
            .iter()
            .find(|p| p["source"] == "u" && p["message"].as_str().unwrap().contains(expected))
            .unwrap_or_else(|| panic!("{assignment}: {issues:?}"));
        let start = assignment.rfind(target).unwrap() as u32;
        assert_eq!(
            problem["range"],
            range(3, start, start + target.len() as u32),
            "{problem}"
        );
        assert!(
            !symbols
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["selectionRange"]["start"]["line"] == 3),
            "{symbols}"
        );
        expect_hover(&mut c, &uri, &text, "let aft§er", "after: str");
    }
    c.finish();
}

#[test]
fn nested_rest_writes_discard_names_and_keep_scope_and_original_symbols() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Red { fn red() -> int: 1 }\n",
        "class Blue { fn blue() -> int: 2 }\n",
        "let _ = 7\n",
        "let front: any = Blue()\nlet last: any = Red()\nlet center: any = 0\n",
        "if true {\n",
        "  (front, (_, ...center, last), ..._) = last, (0, front, front, front), 4, 5\n",
        "  front.red()\n  center[0].blue()\n  last.blue()\n",
        "}\n",
        "front.blue()\nlast.red()\n",
        "let saved = _\n",
        "let a, b = Red(), Blue()\n",
        "a.red()\nb.blue()\n",
        "fn pair() -> (Red, Blue) { return Red(), Blue() }\n",
        "let result: any = 1\nresult = b, a\nresult[1].red()\n",
        "front, last = pair()\nfront.red()\nlast.blue()\n",
    );
    let uri = c.open(&root.path().join("nested.u"), text);
    for (marker, expected) in [
        ("  front.§red", "red"),
        ("center[0].§blue", "blue"),
        ("  last.§blue", "blue"),
        ("front.§blue", "blue"),
        ("last.§red", "red"),
        ("a.§red", "red"),
        ("b.§blue", "blue"),
        ("result[1].§red", "red"),
        ("\nfront.§red", "red"),
        ("\nlast.§blue", "blue"),
    ] {
        includes(&mut c, &uri, text, marker, expected);
    }
    expect_hover(&mut c, &uri, text, "...cen§ter", "center: [Blue]");
    expect_hover(&mut c, &uri, text, "let sa§ved", "saved: int");
    let mut target = spot(&uri, text, "...cen§ter");
    let def = c.call("textDocument/definition", target.clone());
    assert_eq!(def[0]["range"], range(5, 4, 10), "{def}");
    let prep = c.call("textDocument/prepareRename", target.clone());
    assert_eq!(prep["placeholder"], "center", "{prep}");
    assert_eq!(
        prep["range"]["start"],
        spot(&uri, text, "...§center")["position"]
    );
    target["newName"] = json!("middle");
    let edits = c.call("textDocument/rename", target);
    assert_eq!(
        edits["changes"][&uri].as_array().unwrap().len(),
        3,
        "{edits}"
    );
    for marker in ["(§_, ...center", "...§_)"] {
        assert!(
            c.call("textDocument/definition", spot(&uri, text, marker))
                .is_null()
        );
    }
    let mut discard = spot(&uri, text, "let §_ =");
    discard["context"] = json!({"includeDeclaration":true});
    assert_eq!(
        c.call("textDocument/references", discard)
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
    assert!(
        !hints
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == 1 && h["position"]["line"] == 7),
        "{hints}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}
