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
fn qualified_receivers_and_chains_specialize_callable_signatures() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"class Row {
    let n = 1
    fn score() -> int: self.n
    fn add(delta: int = 1) -> int { self.n += delta; self.n }
}
fn scale(input: int, *, factor: int = 2) -> int: input * factor
let row = Row()
let rows = [row]
let plain = Row::add(row)
let live = Row::add(&row, delta: 3)
let saved = Row::add
let output = saved(&row, 4)
let ordered = Array::asSorted(rows, key: |item| item.score())
Array::push(&rows, row)
let name = str::toUppercase("go")
let typed = Option::Some(3).unwrapOr(0)
let values = rows.iter().map(|r| r.score()).filter(predicate: |n| n > 0).collect()
let each = rows.map(function: |entry| entry.score(), strict: true)
let scaled = values[0].scale(factor: 3)
let sorted = rows.as_sorted(key: |old| old.score())
let tail = rows[1::1]
"#;
    let uri = c.open(&dir.path().join("dispatch.u"), source);
    for (marker, expected) in [
        ("let pl§ain", "plain: int"),
        (
            "let sa§ved",
            "saved: fn add(self: Row, /, delta: int = 1) -> int",
        ),
        ("let ord§ered", "ordered: [Row]"),
        ("let val§ues", "values: [int]"),
        ("let e§ach", "each: Iterator<int>"),
        ("let scal§ed", "scaled: int"),
        ("let typ§ed", "typed: int"),
        ("let so§rted", "sorted: [Row]"),
        ("|i§tem|", "item: Row"),
        ("|§r|", "r: Row"),
        ("|§n|", "n: int"),
        ("|ent§ry|", "entry: Row"),
        (
            "Row::a§dd(&row",
            "fn add(self: Row, /, delta: int = 1) -> int",
        ),
        (
            "Array::asS§orted",
            "fn asSorted(self: Array<Row>, /, *, key: fn(Row) -> any",
        ),
        ("rows.i§ter()", "fn iter() -> Iterator<Row>"),
        (
            "iter().m§ap(",
            "fn map<U>(function: fn(Row) -> U, *, strict: bool = false) -> Iterator<U>",
        ),
        (
            ".fi§lter(",
            "fn filter(predicate: fn(int) -> any) -> Iterator<int>",
        ),
        (").col§lect()", "fn collect() -> [int]"),
        ("[0].sca§le(", "fn scale(*, factor: int = 2) -> int"),
    ] {
        hover(&mut c, &uri, source, marker, expected);
    }
    for (marker, expected) in [
        ("Row::add(§&row", "self: Row"),
        ("&row, delta: §3", "delta: int = 1"),
        ("saved(§&row", "self: Row"),
        ("Array::asSorted(rows, key: §|item|", "key: fn(Row) -> any"),
        ("Array::push(§&rows", "self: Array<Row>"),
        ("str::toUppercase(§", "self: str"),
        ("iter().map(§|r|", "function: fn(Row) -> U"),
        ("filter(predicate: §|n|", "predicate: fn(int) -> any"),
        ("map(function: §|entry|", "function: fn(Row) -> U"),
        ("scale(factor: §3)", "factor: int = 2"),
    ] {
        active(&mut c, &uri, source, marker, expected);
    }
    for (marker, name) in [
        ("Array::§asSorted", "append"),
        ("iter().§map(", "filter"),
        ("values[0].§scale", "scale"),
        ("entry.§score()", "score"),
    ] {
        includes(&mut c, &uri, source, marker, name);
    }
    let class = c.call(
        "textDocument/completion",
        spot(&uri, source, "Row::§add(row"),
    );
    assert!(labels(&class).contains(&"add") && !labels(&class).contains(&"n"));
    for (marker, line) in [("Row::a§dd(&row", 3), ("[0].sca§le", 5)] {
        let def = c.call("textDocument/definition", spot(&uri, source, marker));
        assert_eq!(def[0]["uri"], uri);
        assert_eq!(def[0]["range"]["start"]["line"], line);
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (i, (partial, label)) in [
        ("Array::", "push"),
        ("Row::", "score"),
        ("rows.iter().", "map"),
        ("rows.map(|record| record.", "score"),
        ("Array::asSorted(rows, key: |record| record.", "score"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{source}\n{partial}");
        c.change(&uri, &text, i as u32 + 2);
        includes(&mut c, &uri, &text, &format!("\n\n{partial}§"), label);
    }
    c.finish();
}

#[test]
fn qualified_methods_on_union_receivers_keep_the_combined_output() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"let rows = [[1], ["u"]]
let sizes = [[1,2], []].iter().map(Array::len).collect()
let checks = [{"a":1}, {}].map(Dict::isEmpty).collect()
let filtered = rows.filter(Array::isEmpty).collect()
let ordered = rows.sorted(key: Array::len)
let stored = [Array::len]
let copied = rows.map(stored[0]).collect()
let row = if true { [1] } else { ["u"] }
let n = Array::len(&row)
let removed = Array::removeAt(row, 0)
let take = Array::removeAt
let output = rows.map(take, [0,0]).collect()
let reversed = rows.map(Array::asReversed).collect()
let options = rows.map(Array::getOption, [0,0])
let cursor = Array::iter(row)
let collected = cursor.collect()
let mapped = cursor.map(str).collect()
"#;
    let uri = c.open(&dir.path().join("union.u"), source);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, expected) in [
        ("let si§zes", "sizes: [int]"),
        ("let ch§ecks", "checks: [bool]"),
        ("let f§iltered", "filtered: [[int] | [str]]"),
        ("let ord§ered", "ordered: [[int] | [str]]"),
        ("let cop§ied", "copied: [int]"),
        ("let §n =", "n: int"),
        ("let rem§oved", "removed: int | str"),
        ("let out§put", "output: [int | str]"),
        ("let rev§ersed", "reversed: [[int] | [str]]"),
        (
            "let opt§ions",
            "options: Iterator<Option<int> | Option<str>>",
        ),
        ("let cur§sor", "cursor: Iterator<int> | Iterator<str>"),
        ("let collec§ted", "collected: [int | str]"),
        ("let ma§pped", "mapped: [str]"),
        ("cursor.co§llect", "fn collect() -> [int | str]"),
        (
            "cursor.m§ap",
            "fn map(function: any, *iterables: Iterable<any>, strict: bool = false) -> Iterator<any>",
        ),
    ] {
        hover(&mut c, &uri, source, marker, expected);
    }
    active(
        &mut c,
        &uri,
        source,
        "Array::removeAt(row, §0)",
        "index: int",
    );
    includes(&mut c, &uri, source, "cursor.§collect", "map");
    includes(&mut c, &uri, source, "cursor.§map", "collect");
    includes(
        &mut c,
        &uri,
        source,
        "rows.map(take, [0,0]).§collect",
        "collect",
    );
    c.finish();
}

#[test]
fn stored_qualified_signatures_include_self_even_inside_collections() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"let stored = [Array::len]
let table = {"count": Dict::len}
let pair = (Array::len, "word".len)
let count = stored[0]([1])
let entries = table["count"]({1:2})
let edits = [Array::removeAt]
"#;
    let uri = c.open(&dir.path().join("stored.u"), source);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, expected) in [
        ("let st§ored", "stored: [fn len(self: Array<T>, /) -> int]"),
        (
            "let ta§ble",
            "table: dict<str, fn len(self: Dict<K, V>, /) -> int>",
        ),
        (
            "let pa§ir",
            "pair: (fn len(self: Array<T>, /) -> int, fn len() -> int)",
        ),
        (
            "let ed§its",
            "edits: [fn removeAt(self: Array<T>, index: int, /) -> T]",
        ),
    ] {
        hover(&mut c, &uri, source, marker, expected);
    }
    active(&mut c, &uri, source, "stored[0](§[1])", "self: Array<int>");
    active(
        &mut c,
        &uri,
        source,
        r#"table["count"](§{1"#,
        "self: Dict<int, int>",
    );
    c.finish();
}

#[test]
fn stored_methods_and_intrinsics_show_the_callers_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"let o = Option::Some(3)
let r: Result<int, str> = Result::Err("bad")
let fallback = o.unwrapOr
let apply = o.map
let changeError = r.mapErr
let free = Option::unwrapOr
let words = ["example"]
let setters = [words.push]
let readers = {"read": words.getOption}
let pair = (o.unwrapOr, words.removeAt)
let handlers = [Array::len]
let getHandler = handlers.getOption
let setter = setters.getOption(0)
let callbacks = [o.unwrapOr]
let getCallback = callbacks.getOption
let split = "one,two".split
let find = {"name": 1}.get
let parse = int
let number = fallback(fallback: 0)
let mapped = apply(transform: |n| n + 1)
let message = changeError(transform: str::len)
let fields = split(maxSplit: 1)
let value = find("name", 2)
let amount = parse("ff", base: 16)
"#;
    let uri = c.open(&dir.path().join("methods.u"), source);
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    for (marker, expected) in [
        (
            "let fall§back",
            "fallback: fn unwrapOr(fallback: int) -> int",
        ),
        (
            "let ap§ply",
            "apply: fn map<U>(transform: fn(int) -> U) -> Option<U>",
        ),
        (
            "let ch§angeError",
            "changeError: fn mapErr<F>(transform: fn(str) -> F) -> Result<int,F>",
        ),
        (
            "let fr§ee",
            "free: fn unwrapOr(value: Option<T>, fallback: T) -> T",
        ),
        ("let set§ters", "setters: [fn push(value: str, /) -> ()]"),
        (
            "let getH§andler",
            "-> Option<fn len(self: Array<T>, /) -> int>",
        ),
        (
            "let se§tter =",
            "setter: Option<fn push(value: str, /) -> ()>",
        ),
        (
            "setters.get§Option",
            "-> Option<fn push(value: str, /) -> ()>",
        ),
        (
            "let getC§allback",
            "-> Option<fn unwrapOr(fallback: int) -> int>",
        ),
        (
            "let rea§ders",
            "readers: dict<str, fn getOption(index: int, /) -> Option<str>>",
        ),
        (
            "let pa§ir",
            "pair: (fn unwrapOr(fallback: int) -> int, fn removeAt(index: int, /) -> str)",
        ),
        (
            "let spl§it",
            "split: fn split(sep: str | () = (), maxSplit: int = -1) -> [str]",
        ),
        (
            "let fi§nd",
            "find: fn get(key: str, /) -> any | fn get<F>(key: str, fallback: F, /) -> int | F",
        ),
        (
            "let par§se",
            "parse: fn int(value: any = 0, /) -> int | fn int(value: any, /, base: int = 10) -> int",
        ),
    ] {
        hover(&mut c, &uri, source, marker, expected);
    }
    for (marker, expected) in [
        ("fallback(fallback: §0)", "fallback: int"),
        ("apply(transform: §|n|", "transform: fn(int) -> U"),
        ("split(maxSplit: §1)", "maxSplit: int = -1"),
        ("base: §16", "base: int = 10"),
    ] {
        active(&mut c, &uri, source, marker, expected);
    }
    c.finish();
}

#[test]
fn union_members_do_not_rename_an_unrelated_free_function() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"fn label(input: any) -> str: "free"
class Left { fn label() -> int: 1 }
class Right { fn label() -> bool: true }
let methods = if true { Left() } else { Right() }
let mixed = if true { Left() } else { "word" }
let plain = if true { [1] } else { "word" }
let choice = methods.label()
let invalid = mixed.label()
let valid = plain.label()
"#;
    let uri = c.open(&dir.path().join("dispatch.u"), source);
    let here = |marker| spot(&uri, source, marker);
    for marker in ["methods.l§abel", "mixed.l§abel"] {
        assert!(
            c.call("textDocument/definition", here(marker)).is_null(),
            "{marker}"
        );
        assert!(
            c.call("textDocument/prepareRename", here(marker)).is_null(),
            "{marker}"
        );
    }
    hover(&mut c, &uri, source, "let cho§ice", "choice: int | bool");
    let resolved = c.call("textDocument/definition", here("plain.l§abel"));
    assert_eq!(resolved[0]["range"], range(0, 3, 8));
    let mut rename = here("fn l§abel(input");
    rename["newName"] = json!("formatLabel");
    let edits = c.call("textDocument/rename", rename);
    let changes = edits["changes"][&uri].as_array().unwrap();
    assert_eq!(changes.len(), 2, "{edits}");
    assert!(changes.iter().any(|edit| edit["range"] == range(8, 18, 23)));
    c.finish();
}

#[test]
fn chain_aliases_and_qualified_interfaces_keep_the_declared_receiver_types() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"use python.repr as show
interface Score<T> { fn score() -> T }
class Model {}
impl Score<int> for Model { fn score() -> int: 7 }
let model = Model()
let scored = Score::score(model)
let saved = Score::score
let indirect = saved(&model)
let rows = [model]
let order = Array::asSorted
let records = order(&rows, key: |item| item.score())
let words = ["one", "two"]
let sizes = words.iter().map(str::len).collect()
let mapped = rows.map(strict: true, function: |m| m.score()).collect()
fn countWords(words: [str]) -> int: words.len()
let total = words.countWords()
fn scale(x: int, factor: int = 1) -> int: x * factor
let times = scale
let n = 3
let scaled = n.times(2)
let combine = |x: int, k: int| x * k
let product = n.combine(2)
fn typed(op: fn(int,int) -> int) -> int: n.op(3)
let text = n.show()
let points = (1, 2).iter().collect()
let added = Add::add(n, n)
let same = any::eq(n, n)
let split = "abc".split(maxsplit: 1)
let divided = str::split("abc", maxSplit: 2)
extern c "fixture" { fn read(x:float)->int }
let ratio = 3.0
let readout = ratio.read()
"#;
    let uri = c.open(&dir.path().join("aliases.u"), source);
    for (marker, expected) in [
        ("let sco§red", "scored: int"),
        ("let in§direct", "indirect: int"),
        ("let rec§ords", "records: [Model]"),
        ("let siz§es", "sizes: [int]"),
        ("let ma§pped", "mapped: [int]"),
        ("let poi§nts", "points: [int]"),
        ("let te§xt", "text: str"),
        ("let sa§me", "same: bool"),
        ("|§m|", "m: Model"),
        ("n.ti§mes", "fn scale(factor: int = 1) -> int"),
        ("n.sh§ow", "fn repr() -> str"),
        ("n.o§p(", "op: fn(int) -> int"),
        ("ratio.re§ad", "fn read() -> int"),
    ] {
        hover(&mut c, &uri, source, marker, expected);
    }
    for (marker, expected) in [
        ("Score::score(§model", "self: Score<int>"),
        ("saved(§&model", "self: Score<int>"),
        ("order(&rows, key: §", "key: fn(Model) -> any"),
        ("Add::add(§n", "self: Add<int, int>"),
        ("any::eq(§n", "self: any"),
        ("n.times(§2", "factor: int = 1"),
        ("n.combine(§2", "k: int"),
        ("n.op(§3", "int"),
        ("maxsplit: §1", "maxSplit: int = -1"),
        ("maxSplit: §2", "maxSplit: int = -1"),
    ] {
        active(&mut c, &uri, source, marker, expected);
    }
    for (marker, name) in [
        ("n.§times", "times"),
        ("n.§show", "show"),
        ("n.§op", "op"),
        ("ratio.§read", "read"),
        ("(1, 2).§iter", "map"),
        ("words.§countWords", "countWords"),
    ] {
        includes(&mut c, &uri, source, marker, name);
    }
    let rows = c.call("textDocument/completion", spot(&uri, source, "rows.§map"));
    assert!(!labels(&rows).contains(&"countWords"));
    let help = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "n.show(§)"),
    );
    assert_eq!(help["signatures"][0]["parameters"], json!([]), "{help}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = format!("{source}rows.map(strict: true, function: |item| item.");
    c.change(&uri, &partial, 2);
    includes(&mut c, &uri, &partial, "function: |item| item.§", "score");
    c.finish();
}

#[test]
fn legacy_names_navigate_to_canonical_symbols_without_extra_suggestions() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = snippets(dir.path());
    let source = r#"use python as py
let first = py.import_module("math")
let second = py.importModule("math")
let original = py.Ellipsis
let now = py.ellipsis
let check = any_of([true])
let camel = anyOf([true])
let old = "abc".upper()
let new = str::toUppercase("abc")
let xs = [1]
let i = 0
let step = 1
let tail = xs[i::step]
"#;
    let uri = c.open(&dir.path().join("aliases.u"), source);
    for (old, canonical, label) in [
        ("py.im§port_module", "py.im§portModule", "fn importModule("),
        ("py.El§lipsis", "py.el§lipsis", "let ellipsis: any"),
        ("an§y_of(", "an§yOf(", "fn anyOf<T>"),
        (".up§per(", "::toU§ppercase", "fn toUppercase() -> str"),
    ] {
        let original = c.call("textDocument/definition", spot(&uri, source, old));
        let new = c.call("textDocument/definition", spot(&uri, source, canonical));
        assert!(
            original[0]["uri"]
                .as_str()
                .is_some_and(|uri| uri.starts_with("u://stdlib/"))
        );
        assert_eq!(original, new, "{old}");
        hover(&mut c, &uri, source, old, label);
    }
    for (marker, old, new) in [
        ("py.§importModule", "import_module", "importModule"),
        ("py.§importModule", "Ellipsis", "ellipsis"),
        ("py.§importModule", "isinstance", "isInstance"),
        ("§anyOf(", "any_of", "anyOf"),
        (".§upper(", "upper", "toUppercase"),
    ] {
        let matches = c.call("textDocument/completion", spot(&uri, source, marker));
        assert!(
            labels(&matches).contains(&new) && !labels(&matches).contains(&old),
            "{marker}"
        );
    }
    // Adjacent colons are also used by slices. The step is a local identifier.
    hover(&mut c, &uri, source, "::st§ep", "let step: int");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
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
            "fn asSorted(*, key: fn(&Row) -> any, reverse: bool = false) -> [&Row]",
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
