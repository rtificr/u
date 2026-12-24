//! Generator declarations through real requests, including incomplete edits.
use super::flow::{includes, spot};
use super::*;

#[test]
fn generators_keep_declared_generic_items_across_calls_and_impls() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Row { fn read() -> int: 1 }\n",
        "fn* copies<T>(sample: T) -> Iterator<T> { yield sample; yield from [sample] }\n",
        "fn* records(items: [Row]) -> Iterator<(Row, int)> {\n",
        "    fn* local(row: Row) -> Iterator<Row> { yield row }\n",
        "    for item in items { for sub in local(item) { yield sub, sub.read() } }\n",
        "}\n",
        "class Stream { fn* rows(seed: Row) -> Iterator<Row> { yield from copies(seed) } }\n",
        "impl Iterable<Row> for Stream { fn* iter() -> Iterator<Row> { yield from self.rows(Row()) } }\n",
        "impl fn*(first: Row) -> Iterator<Row> for Stream { yield first; yield from self.iter() }\n",
        "let stream = Stream()\n",
        "let cursor = copies(sample: Row())\n",
        "let maybe = cursor.next()\n",
        "let data = records([Row()])\n",
        "for value, n in data { value.read() }\n",
        "for member in stream.rows(Row()) { member.read() }\n",
        "for called in stream(Row()) { called.read() }\n",
        "for direct in copies(Row()) { direct.read() }\n",
    );
    let uri = c.open(&root.path().join("items.u"), source);
    let at = |marker| spot(&uri, source, marker);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for marker in [
        "sub.§read",
        "value.§read",
        "member.§read",
        "called.§read",
        "direct.§read",
    ] {
        includes(&mut c, &uri, source, marker, "read");
        let definition = c.call("textDocument/definition", at(marker));
        assert_eq!(
            definition[0]["range"],
            range(0, 15, 19),
            "{marker}: {definition}"
        );
    }
    for (marker, expected) in [
        ("fn* cop§ies", "fn* copies<T>"),
        ("let cur§sor", "Iterator<Row>"),
        ("let ma§ybe", "Option<Row>"),
        ("let da§ta", "Iterator<(Row, int)>"),
        ("yield su§b,", "sub: Row"),
    ] {
        let hover = c.call("textDocument/hover", at(marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{marker}: {hover}"
        );
    }
    includes(&mut c, &uri, source, "cursor.§next", "next");
    includes(&mut c, &uri, source, "self.§rows", "rows");
    for (marker, expected) in [
        ("copies(§seed)", "sample: T"),
        ("stream(§Row())", "first: Row"),
        ("local(§item)", "row: Row"),
    ] {
        let help = c.call("textDocument/signatureHelp", at(marker));
        assert_eq!(
            help["signatures"][0]["parameters"][0]["label"], expected,
            "{marker}: {help}"
        );
    }
    let definition = c.call("textDocument/definition", at("yield from [sa§mple]"));
    assert_eq!(definition[0]["range"], range(1, 14, 20), "{definition}");
    let mut refs = at("yield sa§mple;");
    refs["context"] = json!({"includeDeclaration":true});
    let links = c.call("textDocument/references", refs);
    assert_eq!(links.as_array().unwrap().len(), 4, "{links}");
    let mut rename = at("yield from [sa§mple]");
    rename["newName"] = json!("example");
    let changes = c.call("textDocument/rename", rename);
    assert_eq!(
        changes["changes"][&uri].as_array().unwrap().len(),
        4,
        "{changes}"
    );
    // Keep the declared cursor item type when a partial edit disables checking.
    let partial = source
        .replace("sub.read()", "sub.")
        .replace("value.read()", "value.");
    c.change(&uri, &partial, 2);
    for marker in ["sub.§ ", "value.§ ", "called.§read", "direct.§read"] {
        includes(&mut c, &uri, &partial, marker, "read");
    }
    c.finish();
}

#[test]
fn generators_keep_callback_inputs_for_direct_and_delegated_yields() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "class Row { fn read() -> int: 1 }\n",
        "fn* transforms() -> Iterator<fn(Row) -> int> {\n",
        "    yield |first| first.read()\n",
        "    yield from [|second| second.read()]\n",
        "    yield from (|third| third.read(),)\n",
        "}\n",
    );
    let uri = c.open(&root.path().join("callbacks.u"), source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (i, text) in [source.to_owned(), source.replace(".read()", ".")]
        .iter()
        .enumerate()
    {
        if i > 0 {
            c.change(&uri, text, 2);
        }
        for name in ["first", "second", "third"] {
            includes(&mut c, &uri, text, &format!("{name}.§"), "read");
            let hover = c.call(
                "textDocument/hover",
                spot(&uri, text, &format!("|§{name}|")),
            );
            assert!(
                hover["contents"]["value"]
                    .as_str()
                    .is_some_and(|s| s.contains(&format!("{name}: Row"))),
                "{name}: {hover}"
            );
        }
    }
    c.finish();
}

#[test]
fn generators_keep_plain_declarations_in_sidecars() {
    let root = tempfile::tempdir().unwrap();
    let lib = root.path().join("feed.u");
    let sidecar = root.path().join("feed.ui");
    fs::write(&lib, "pub fn* rows() -> Iterator<int> { yield 4 }\n").unwrap();
    fs::write(&sidecar, "module feed\nfn rows() -> Iterator<int>\n").unwrap();
    let source = "use feed as lib\nlet cursor = lib.rows()\n";
    let mut c = Client::start(root.path(), json!({}));
    let uri = c.open(&root.path().join("main.u"), source);
    let at = spot(&uri, source, "lib.r§ows()");
    for (request, target) in [
        ("textDocument/definition", &lib),
        ("textDocument/declaration", &sidecar),
    ] {
        let links = c.call(request, at.clone());
        assert_eq!(links[0]["uri"], file(target), "{links}");
    }
    let links = c.call(
        "textDocument/implementation",
        super::at(&file(&sidecar), 1, 4),
    );
    assert_eq!(links[0]["uri"], file(&lib), "{links}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn generators_only_color_and_reserve_the_statement_words() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "fn yield(from: int) -> int: from\n",
        "let from = 7\n",
        "fn* rows() -> Iterator<int> {\n",
        "    fn normal() -> int { yield(6); return 3 }\n",
        "    let f = || { yield(5); return 4 }\n",
        "    yield yield(from: f())\n",
        "    yield (from)\n",
        "    yield from [from, normal()]\n",
        "}\n",
        "yield(3)\n",
    );
    let uri = c.open(&root.path().join("names.u"), source);
    let at = |marker| spot(&uri, source, marker);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (line, start, end, expected) in [
        (
            5,
            4,
            20,
            json!([5, 4, 5, 15, 0, 0, 6, 5, 12, 0, 0, 6, 4, 7, 0]),
        ),
        (6, 4, 15, json!([6, 4, 5, 15, 0, 0, 7, 4, 8, 0])),
        (
            7,
            4,
            20,
            json!([7, 4, 5, 15, 0, 0, 6, 4, 15, 0, 0, 6, 4, 8, 0]),
        ),
    ] {
        let request = json!({"textDocument":{"uri":uri},"range":range(line,start,end)});
        let tokens = c.call("textDocument/semanticTokens/range", request);
        assert_eq!(tokens["data"], expected, "{tokens}");
    }
    for marker in ["yi§eld yield", "yield fr§om ["] {
        assert_eq!(
            c.call("textDocument/prepareRename", at(marker)),
            Value::Null
        );
        assert_eq!(c.call("textDocument/definition", at(marker)), Value::Null);
    }
    for (marker, expected) in [
        ("yield yi§eld", range(0, 3, 8)),
        ("yi§eld(6)", range(0, 3, 8)),
        ("yi§eld(5)", range(0, 3, 8)),
        ("yield (fr§om)", range(1, 4, 8)),
        ("[fr§om,", range(1, 4, 8)),
    ] {
        let location = c.call("textDocument/definition", at(marker));
        assert_eq!(location[0]["range"], expected, "{marker}: {location}");
    }
    let mut rename = at("fn yi§eld");
    rename["newName"] = json!("emit");
    let changes = c.call("textDocument/rename", rename);
    assert_eq!(
        changes["changes"][&uri].as_array().unwrap().len(),
        5,
        "{changes}"
    );
    c.finish();
}

#[test]
fn generators_reject_renames_that_would_parse_as_suspensions() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "fn emit() -> int: 2\n",
        "fn plain(x: int) -> int: x\n",
        "fn* rows(values: [int]) -> Iterator<int> { emit(); yield values[0] }\n",
        "plain(2)\n",
    );
    let uri = c.open(&root.path().join("rename.u"), source);
    for (marker, name, valid) in [
        ("fn em§it", "yield", false),
        ("yield va§lues", "from", false),
        ("fn pl§ain", "yield", true),
        ("(§x: int", "from", true),
    ] {
        let mut params = spot(&uri, source, marker);
        params["newName"] = json!(name);
        let changes = c.call("textDocument/rename", params);
        assert_eq!(!changes.is_null(), valid, "{marker}: {changes}");
    }
    c.finish();
}

#[test]
fn generators_suggest_keywords_only_at_legal_sites_in_edited_text() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "fn ordinary() { yie }\n",
        "fn* rows(source: [int]) -> Iterator<int> {\n",
        "    fn normal() { yie }\n",
        "    let f = || { yie }\n",
        "    let operand = if true { yie } else { 0 }\n",
        "    try { yie } except { yie }\n",
        "    with session { yie }\n",
        "    if true { for item in source { yie } }\n",
        "    match Some(1) { Some(v) { yie } None { return } }\n",
        "    fn* nested() -> Iterator<int> { yie }\n",
        "    yield fr\n",
        "    let value = fr\n",
        "    yie\n",
        "}\n",
    );
    let uri = c.open(&root.path().join("keywords.u"), source);
    for (marker, wanted, allowed) in [
        ("ordinary() { yie§", "yield", false),
        ("normal() { yie§", "yield", false),
        ("|| { yie§", "yield", false),
        ("operand = if true { yie§", "yield", false),
        ("try { yie§", "yield", false),
        ("except { yie§", "yield", false),
        ("session { yie§", "yield", false),
        ("in source { yie§", "yield", true),
        ("Some(v) { yie§", "yield", true),
        ("Iterator<int> { yie§", "yield", true),
        ("yield fr§", "from", true),
        ("value = fr§", "from", false),
        ("    yie§\n}", "yield", true),
    ] {
        let completion = c.call("textDocument/completion", spot(&uri, source, marker));
        let keyword = completion["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == wanted && item["kind"] == 14);
        assert_eq!(keyword, allowed, "{marker}: {completion}");
    }
    let head = "fn* rows(source: [int]) -> Iterator<int> {\n    ";
    // Invalid nested items are skipped as a unit by parser recovery. Their
    // interiors still cannot inherit the surrounding generator's keywords.
    for (i, (tail, allowed)) in [
        ("try { yie", false),
        ("for x in source { try { yie", false),
        ("let d = {\n    yie", false),
        ("fn partial(x:) { yie", false),
        ("fn partial(x:) {}\n    yie", true),
        ("try { x() }\n    yie", true),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{head}{tail}");
        c.change(&uri, &text, i as u32 + 2);
        let completion = c.call("textDocument/completion", spot(&uri, &text, "yie§"));
        assert_eq!(labels(&completion).contains(&"yield"), allowed, "{tail}");
    }
    for (i, (tail, wanted)) in [
        ("yie", "yield"),
        ("yield ", "from"),
        ("yield from ", "source"),
        ("yield from \n}", "source"),
        ("yield from # pending\n}", "source"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{head}{tail}");
        c.change(&uri, &text, i as u32 + 10);
        includes(
            &mut c,
            &uri,
            &text,
            &format!("    {}§", tail.split(['\n', '#']).next().unwrap()),
            wanted,
        );
        if tail.contains("from") {
            let request = json!({"textDocument":{"uri":uri},"range":range(1,4,14)});
            let tokens = c.call("textDocument/semanticTokens/range", request);
            assert_eq!(
                tokens["data"],
                json!([1, 4, 5, 15, 0, 0, 6, 4, 15, 0]),
                "{tail}: {tokens}"
            );
            assert_eq!(
                c.call("textDocument/prepareRename", spot(&uri, &text, "so§urce:")),
                Value::Null
            );
        }
    }
    c.finish();
}

#[test]
fn generator_snippets_are_for_calls_and_never_partial_declarations() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let head = "class Row {}\nfn* rows(seed: Row) -> Iterator<Row> { yield seed }\n";
    let uri = c.open(&root.path().join("snippets.u"), head);
    for (i, (suffix, label, expected)) in [
        (
            "fn* wrapper() -> Iterator<Row> { yield from ro",
            "rows",
            Some("rows(${1:seed})$0"),
        ),
        ("pub fn* ro", "rows", None),
        ("fn*lookup(item: Ro", "Row", None),
        ("impl fn*(item: Ro", "Row", None),
        ("pub fn* collect<T>(\n    item: [Ro", "Row", None),
        ("impl fn*(\n    *items: Ro", "Row", None),
        ("class Feed { fn* get(**kw: Ro", "Row", None),
        ("fn* get(x: Row = Row(), *, y: fn(Ro", "Row", None),
        ("fn* get() -> Iterator<(int, Ro", "Row", None),
        ("fn* get() -> Iterator<(int, # value\n Ro", "Row", None),
        ("fn* get(item: Row)\nprint(Ro", "Row", Some("Row()$0")),
        ("fn* get(x: Row = rows(seed: Ro", "Row", Some("Row()$0")),
        ("fn* get(x: Row = Ro", "Row", Some("Row()$0")),
        (
            "fn* get() -> Iterator<Row> { yield Ro",
            "Row",
            Some("Row()$0"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{head}{suffix}");
        c.change(&uri, &text, i as u32 + 2);
        let completion = c.call(
            "textDocument/completion",
            spot(&uri, &text, &format!("{suffix}§")),
        );
        let item = completion["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == label)
            .unwrap_or_else(|| panic!("{suffix}: {completion}"));
        assert_eq!(item["insertText"].as_str(), expected, "{suffix}: {item}");
    }
    // An unfinished declaration can share its name with a visible function.
    // Its parameters must not acquire signature help or argument suggestions.
    for (i, (suffix, call)) in [
        ("pub fn* rows(", false),
        ("fn rows(", false),
        ("fn* get(item: Row = rows(", true),
        ("fn* get() -> Iterator<Row> { yield from rows(", true),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{head}{suffix}");
        c.change(&uri, &text, 100 + i as u32);
        let here = spot(&uri, &text, &format!("{suffix}§"));
        let signature = c.call("textDocument/signatureHelp", here.clone());
        assert_eq!(!signature.is_null(), call, "{suffix}: {signature}");
        let completion = c.call("textDocument/completion", here);
        assert_eq!(labels(&completion).contains(&"seed:"), call, "{suffix}");
    }
    c.finish();
}

#[test]
fn generators_format_and_diagnose_each_yielded_value() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let input = "fn*rows()->Iterator<int>{yield from[1,2]}\n";
    let uri = c.open(&root.path().join("format.u"), input);
    let edits = c.call("textDocument/formatting", at(&uri, 0, 0));
    let mut result = input.to_owned();
    for edit in edits.as_array().unwrap().iter().rev() {
        let col = |side: &str| edit["range"][side]["character"].as_u64().unwrap() as usize;
        result.replace_range(col("start")..col("end"), edit["newText"].as_str().unwrap());
    }
    assert_eq!(
        result,
        "fn* rows() -> Iterator<int> { yield from [1, 2] }\n"
    );
    let invalid =
        "fn* rows() -> Iterator<int> {\n    yield \"x\"\n    yield from [1, \"bad\"]\n}\n";
    c.change(&uri, invalid, 2);
    c.sync(&uri);
    let errors = c.diagnostics(&uri);
    for expected in [range(1, 10, 13), range(2, 19, 24)] {
        assert!(errors.iter().any(|d| d["range"] == expected), "{errors:?}");
    }
    c.finish();
}

#[test]
fn generator_enum_methods_and_cursor_callbacks_keep_their_receiver() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let source = concat!(
        "class Row { fn read() -> int: 1 }\n",
        "enum Box<T> {\n",
        "    Present(T)\n",
        "    Missing\n",
        "    fn* values(box: Box<T>) -> Iterator<T> {\n",
        "        match box { Present(item) { yield item } Missing { return } }\n",
        "    }\n",
        "    fn* once(item: T) -> Iterator<T> { yield item }\n",
        "}\n",
        "let boxed = Present(Row())\n",
        "for row in boxed.values() { row.read() }\n",
        "for outer in Box.values(boxed) { outer.read() }\n",
        "for first in Box.once(Row()) { first.read() }\n",
        "let maybe = boxed.values().next()\n",
        "let saved = maybe.map\n",
        "let a = maybe.map(|direct| direct.read())\n",
        "let b = Option.map(maybe, |explicit| explicit.read())\n",
        "let d = saved(|stored| stored.read())\n",
    );
    let uri = c.open(&root.path().join("box.u"), source);
    c.sync(&uri);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, params) in [
        ("row in boxed.values(§)", json!([])),
        ("Box.values(§boxed)", json!([{"label":"box: Box<T>"}])),
        ("Box.once(§Row()", json!([{"label":"item: T"}])),
    ] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        assert_eq!(
            help["signatures"][0]["parameters"], params,
            "{marker}: {help}"
        );
        assert!(
            help["signatures"][0]["label"]
                .as_str()
                .unwrap()
                .starts_with("fn* ")
        );
    }
    let choices = c.call(
        "textDocument/completion",
        spot(&uri, source, "in boxed.§values()"),
    );
    for name in ["once", "Present", "Missing"] {
        assert!(!labels(&choices).contains(&name), "{choices}");
    }
    for (i, text) in [source.to_owned(), source.replace(".read()", ".")]
        .iter()
        .enumerate()
    {
        if i > 0 {
            c.change(&uri, text, 2);
        }
        for name in ["row", "outer", "first", "direct", "explicit", "stored"] {
            includes(&mut c, &uri, text, &format!("{name}.§"), "read");
            let links = c.call(
                "textDocument/typeDefinition",
                spot(&uri, text, &format!("§{name}.")),
            );
            assert_eq!(links[0]["range"], range(0, 6, 9), "{name}: {links}");
        }
    }
    c.finish();
}
