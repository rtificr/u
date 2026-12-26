//! Primitive annotations and the corresponding prelude functions have
//! separate identities even though they share names.
use super::flow::{includes, spot};
use super::*;

fn completion(c: &mut Client, at: Value, name: &str) -> Value {
    let items = c.call("textDocument/completion", at);
    items["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["label"] == name)
        .unwrap_or_else(|| panic!("missing {name} in {:?}", labels(&items)))
        .clone()
}

#[test]
fn primitive_names_select_types_or_conversions_by_context() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let text = concat!(
        "let parsed: int = int(\"ff\", base: 16)\n",
        "let text: str = str()\n",
        "let number: float = float()\n",
        "let truth: bool = bool()\n",
        "let parse = int\n",
        "let n = parse(\"10\", 2)\n",
        "let magnitude = abs\n",
        "parsed.bitand(12)\n",
        "int().invert()\n",
        "str(n).split()\n",
        "float(n).neg()\n",
        "bool(n).not()\n",
        "n.shl(1)\n",
        "fn read(s: str) -> int: int(s)\n",
    );
    let uri = c.open(&root.path().join("convert.u"), text);
    let at = |marker: &str| spot(&uri, text, marker);
    for (marker, member) in [
        ("parsed.§bitand", "bitAnd"),
        ("int().§invert", "invert"),
        ("str(n).§split", "split"),
        ("float(n).§neg", "neg"),
        ("bool(n).§not", "not"),
        ("n.§shl", "shl"),
    ] {
        includes(&mut c, &uri, text, marker, member);
    }
    for (name, suffix) in [
        ("int", "(\"ff\""),
        ("str", "()"),
        ("float", "()"),
        ("bool", "()"),
    ] {
        let annotation = format!(": {name}§ =");
        let call = format!("= {name}§{suffix}");
        for (marker, file, detail) in [
            (&annotation, "primitives", format!("class {name}")),
            (&call, "prelude", format!("fn {name}(")),
        ] {
            let def = c.call("textDocument/definition", at(marker));
            assert_eq!(
                def[0]["uri"],
                format!("u://stdlib/core/{file}.u"),
                "{marker}: {def}"
            );
            let hover = c.call("textDocument/hover", at(marker));
            assert!(
                hover["contents"]["value"]
                    .as_str()
                    .unwrap()
                    .contains(&detail),
                "{marker}: {hover}"
            );
            let item = completion(&mut c, at(marker), name);
            assert!(
                item["detail"].as_str().unwrap().contains(&detail),
                "{marker}: {item}"
            );
            assert!(item["insertText"].is_null(), "{item}");
            let ty = c.call("textDocument/typeDefinition", at(marker));
            assert_eq!(
                ty[0]["uri"], "u://stdlib/core/primitives.u",
                "{marker}: {ty}"
            );
        }
    }
    let mut params = at("par§sed: int");
    params["range"] = range(0, 0, 32);
    let semantic = c.call("textDocument/semanticTokens/range", params);
    let roles: Vec<_> = semantic["data"]
        .as_array()
        .unwrap()
        .as_chunks::<5>()
        .0
        .iter()
        .filter(|t| t[4] == 8)
        .map(|t| t[3].as_u64().unwrap())
        .collect();
    assert_eq!(roles, vec![2, 12], "{semantic}");
    let tail = completion(&mut c, at("int: in§t(s)"), "int");
    assert_eq!(tail["kind"], 3, "{tail}");
    let convert = completion(&mut c, at("parse = in§t"), "int");
    assert_eq!(convert["insertText"], "int($0)");
    let abs = completion(&mut c, at("magnitude = ab§s"), "abs");
    assert_eq!(abs["insertText"], "abs(${1:value})$0");
    let items = c.call("textDocument/completion", at("int(§\"ff\""));
    assert!(!labels(&items).iter().any(|v| v.ends_with(':')));
    let base = completion(&mut c, at("\"ff\", §base"), "base:");
    assert_eq!(base["insertText"], "base");
    let hover = c.call("textDocument/hover", at("ba§se: 16"));
    assert_eq!(hover["contents"]["value"], "base: int = 10", "{hover}");
    for marker in ["int(\"ff\", base: §16", "parse(\"10\", §2"] {
        let signature = c.call("textDocument/signatureHelp", at(marker));
        assert_eq!(
            signature["signatures"][1]["label"], "fn int(value: any, /, base: int = 10) -> int",
            "{signature}"
        );
        assert_eq!(signature["activeSignature"], 1);
        assert_eq!(signature["activeParameter"], 1);
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (v, (partial, member)) in [
        ("let x: ", "class int"),
        ("let y: in", "class int"),
        ("let z = in", "fn int("),
    ]
    .into_iter()
    .enumerate()
    {
        c.change(&uri, partial, v as u32 + 2);
        let item = completion(&mut c, super::at(&uri, 0, partial.len() as u32), "int");
        assert!(item["detail"].as_str().unwrap().contains(member), "{item}");
    }
    c.change(&uri, "let x = int(\"abcd\", ", 5);
    let end = super::at(&uri, 0, 20);
    let suggestion = completion(&mut c, end.clone(), "base:");
    assert_eq!(suggestion["insertText"], "base: ");
    let signature = c.call("textDocument/signatureHelp", end);
    assert_eq!(signature["activeSignature"], 1, "{signature}");
    assert_eq!(signature["activeParameter"], 1);
    c.finish();
}

#[test]
fn dot_conversions_respect_the_receiver_and_expose_base_only_for_strings() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("foreign.ui"),
        "module foreign\nclass Host { fn read() -> int }\nfn make() -> Host\n",
    )
    .unwrap();
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let text = r#"use foreign
class Render { fn int(width: int) -> str: "box" }
let parse = int
let word = "ff"
let number = 2
let ratio = 3.5
let flag = true
let rows = [1, 2]
let table = {"a": 1}
let ptr = &number
let box = Render()
let based = word.int(base: 16)
let alias = word.parse(base: 16)
let plain = number.int()
let converted = ratio.int()
let yes = flag.float()
let text = rows.str()
let nonempty = table.bool()
let shown = ptr.str()
let custom = box.int(width: 3)
let branch = (1, 2).bool()
let host = foreign.make()
let read = host.read()
"#;
    let uri = c.open(&root.path().join("chain.u"), text);
    let at = |marker: &str| spot(&uri, text, marker);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for marker in ["word.§int", "number.§int", "ratio.§int", "flag.§float"] {
        let items = c.call("textDocument/completion", at(marker));
        let names = labels(&items);
        for label in ["int", "float", "bool", "str", "parse"] {
            assert!(names.contains(&label), "{marker}: {names:?}");
        }
    }
    for marker in ["rows.§str", "table.§bool", "ptr.§str", "(1, 2).§bool"] {
        let items = c.call("textDocument/completion", at(marker));
        let names = labels(&items);
        assert!(
            names.contains(&"bool") && names.contains(&"str"),
            "{marker}: {names:?}"
        );
        for label in ["int", "float", "parse"] {
            assert!(!names.contains(&label), "{marker}: {names:?}");
        }
    }
    let members = c.call("textDocument/completion", at("host.§read"));
    let names = labels(&members);
    assert!(names.contains(&"read"));
    for label in ["int", "float", "bool", "str", "parse"] {
        assert!(!names.contains(&label), "{names:?}");
    }
    let custom = completion(&mut c, at("box.§int"), "int");
    assert_eq!(custom["detail"], "fn int(width: int) -> str");
    for marker in ["word.int(§base", "word.parse(§base"] {
        let base = completion(&mut c, at(marker), "base:");
        assert_eq!(base["detail"], "base: int = 10");
        let help = c.call("textDocument/signatureHelp", at(marker));
        assert_eq!(
            help["signatures"][1]["label"],
            "fn int(base: int = 10) -> int"
        );
        assert_eq!(help["activeSignature"], 1);
    }
    for marker in ["number.int(§)", "ratio.int(§)"] {
        let items = c.call("textDocument/completion", at(marker));
        assert!(!labels(&items).contains(&"base:"));
        let help = c.call("textDocument/signatureHelp", at(marker));
        assert_eq!(help["signatures"].as_array().unwrap().len(), 1);
        assert_eq!(help["signatures"][0]["label"], "fn int() -> int");
    }
    for (i, (partial, expected)) in [("word.", "int($0)"), ("number.", "int()$0")]
        .into_iter()
        .enumerate()
    {
        let src = format!("{text}\n{partial}");
        c.change(&uri, &src, i as u32 + 2);
        let item = completion(&mut c, spot(&uri, &src, &format!("\n{partial}§")), "int");
        assert_eq!(item["insertText"], expected);
    }
    c.finish();
}

#[test]
fn abs_resolves_primitive_results_and_preserves_dynamic_calls_and_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "let magnitude = abs\n",
        "let whole = abs(-2)\n",
        "let decimal = magnitude(-3.5)\n",
        "fn dynamic(x: any) -> any: abs(x)\n",
        "whole.bitxor(1)\ndecimal.neg()\n",
        "let fractional = abs(float(4))\n",
    );
    let uri = c.open(&root.path().join("absolute.u"), text);
    includes(&mut c, &uri, text, "whole.§bitxor", "bitXor");
    includes(&mut c, &uri, text, "decimal.§neg", "neg");
    for (marker, ty) in [
        ("abs(§-2)", "int"),
        ("magnitude(§-3.5)", "float"),
        ("abs(§x)", "any"),
        ("abs(§float", "float"),
    ] {
        let sig = c.call("textDocument/signatureHelp", spot(&uri, text, marker));
        let n = sig["activeSignature"].as_u64().unwrap() as usize;
        assert_eq!(
            sig["signatures"][n]["label"],
            format!("fn abs(value: {ty}, /) -> {ty}"),
            "{marker}: {sig}"
        );
    }
    let hover = c.call("textDocument/hover", spot(&uri, text, "let de§cimal"));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("decimal: float")
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (i, (line, reason)) in [
        ("abs(true)", "abs expects int, float"),
        (
            "int(2, base: 10)",
            "int with an explicit base expects a string",
        ),
        ("int(base: 16)", "missing"),
    ]
    .iter()
    .enumerate()
    {
        c.change(&uri, line, i as u32 + 2);
        c.sync(&uri);
        if line.starts_with("int(2,") {
            let items = c.call("textDocument/completion", spot(&uri, line, "int(2, §base"));
            assert!(!labels(&items).contains(&"base:"));
        }
        let diagnostics = c.diagnostics(&uri);
        assert!(
            diagnostics
                .iter()
                .any(|d| d["message"].as_str().unwrap().contains(reason)),
            "{line}: {diagnostics:?}"
        );
    }
    c.finish();
}

#[test]
fn user_conversions_shadow_values_but_leave_annotations_and_literal_members_intact() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "fn int(text: str) -> str: text\n",
        "fn abs(word: str) -> str: word\n",
        "let typed: int = 3\n",
        "let local = int(text: \"sample\")\n",
        "let other = abs(word: \"word\")\n",
        "local.split()\nother.split()\ntyped.bitand(5)\n",
    );
    let uri = c.open(&root.path().join("shadow.u"), text);
    let at = |marker: &str| spot(&uri, text, marker);
    for (marker, expected) in [
        ("local.§split", "split"),
        ("other.§split", "split"),
        ("typed.§bitand", "bitAnd"),
    ] {
        includes(&mut c, &uri, text, marker, expected);
    }
    for (marker, expected) in [
        ("int(§text: \"sample\"", "fn int(text: str) -> str"),
        ("abs(§word: \"word\"", "fn abs(word: str) -> str"),
    ] {
        let sig = c.call("textDocument/signatureHelp", at(marker));
        assert_eq!(sig["signatures"].as_array().unwrap().len(), 1);
        assert_eq!(sig["signatures"][0]["label"], expected, "{sig}");
    }
    let class = c.call("textDocument/definition", at("typed: i§nt"));
    assert_eq!(class[0]["uri"], "u://stdlib/core/primitives.u");
    let def = c.call("textDocument/definition", at("local = i§nt"));
    assert_eq!(def[0]["uri"], uri);
    let mut p = at("local = in§t");
    p["newName"] = json!("render");
    let changes = c.call("textDocument/rename", p);
    let edits = changes["changes"][&uri].as_array().unwrap();
    assert_eq!(edits.len(), 2, "{edits:?}");
    assert!(edits.iter().all(|e| e["range"]["start"]["line"] != 2));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}
