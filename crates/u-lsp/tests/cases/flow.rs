//! Position-sensitive and cross-module expression resolution through real LSP requests.
use super::*;

pub(super) fn spot(uri: &str, text: &str, marker: &str) -> Value {
    let (head, tail) = marker.split_once('§').expect("cursor marker");
    let needle = format!("{head}{tail}");
    let start = text.find(&needle).expect(marker);
    assert!(
        text.matches(&needle).count() == 1,
        "ambiguous marker {marker}"
    );
    let prefix = &text[..start + head.len()];
    at(
        uri,
        prefix.matches('\n').count() as u32,
        prefix.rsplit('\n').next().unwrap().encode_utf16().count() as u32,
    )
}

pub(super) fn includes(c: &mut Client, uri: &str, text: &str, marker: &str, expected: &str) {
    let items = c.call("textDocument/completion", spot(uri, text, marker));
    assert!(
        labels(&items).contains(&expected),
        "missing {expected} at {marker}, got {:?}, diagnostics: {:?}",
        labels(&items),
        c.diagnostics(uri)
    );
}

#[test]
fn generic_receivers_keep_nested_and_imported_type_identity() {
    let root = tempfile::tempdir().unwrap();
    let lib = root.path().join("cargo.u");
    fs::write(
        &lib,
        concat!(
            "pub class Leaf { fn loaded() -> int: 1 }\n",
            "pub class Wrap<T> {\n fn init(item: T) {}\n fn choose(item: T) -> T: item\n}\n",
            "pub fn gather<Item>(value: Item) -> [Item]: [value]\n",
        ),
    )
    .unwrap();
    let source = concat!(
        "use cargo as lib\nclass Leaf { fn other() -> int: 2 }\n",
        "let data = lib.gather(lib.Leaf())\n",
        "let box = lib.Wrap(data)\n",
        "let result = (box.choose(data)[0])\n",
        "result.loaded()\n",
        "for item in box.choose(data) { item.loaded() }\n",
        "let pair = (Leaf(), data[0])\n",
        "pair[0].other()\npair[1].loaded()\n",
        "let dict = {\"one\": data}\n",
        "dict[\"one\"][0].loaded()\n",
    );
    let mut c = Client::start(root.path(), json!({}));
    let uri = c.open(&root.path().join("main.u"), source);
    for marker in [
        "result.§loaded",
        "item.§loaded",
        "pair[1].§loaded",
        "dict[\"one\"][0].§loaded",
    ] {
        includes(&mut c, &uri, source, marker, "loaded");
    }
    includes(&mut c, &uri, source, "pair[0].§other", "other");
    let def = c.call(
        "textDocument/typeDefinition",
        spot(&uri, source, "res§ult.loaded"),
    );
    assert_eq!(def[0]["uri"], file(&lib), "{def}");
    let hover = c.call("textDocument/hover", spot(&uri, source, "let res§ult ="));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("let result: Leaf"),
        "{hover}"
    );
    let signature = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "(box.choose(§data)"),
    );
    assert!(
        signature["signatures"][0]["label"]
            .as_str()
            .unwrap()
            .contains("item: [Leaf]) -> [Leaf]"),
        "{signature}"
    );
    c.finish();
}

#[test]
fn assignments_callbacks_operators_and_callable_instances() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let text = concat!(
        "class Red { fn red() -> int: 1 }\n",
        "class Blue { fn blue() -> int: 0 }\n",
        "impl Add<Red, Blue> for Red { fn add(other: Red) -> Blue: Blue() }\n",
        "impl fn(n: int) -> Blue for Red { Blue() }\n",
        "let current: any = Red()\ncurrent.red()\n",
        "if true { current = Blue()\n current.blue() }\n",
        "let prior = current\nprior.red()\n",
        "current = Blue()\ncurrent.blue()\n",
        "let keep = |item: any| item\nkeep(Red()).red()\n",
        "fn apply<A, B>(transform: fn(A) -> B, item: A) -> B: transform(item)\n",
        "apply(|x: Red| x + x, Red()).blue()\n",
        "let read = Red()\nread(42).blue()\n",
        "fn project(value: any) -> any: value\n",
        "project(Blue()).blue()\n",
        "(Red() + Red()).blue()\n",
    );
    let uri = c.open(&root.path().join("main.u"), text);
    for marker in ["current.§red()", "prior.§red()", "keep(Red()).§red()"] {
        includes(&mut c, &uri, text, marker, "red");
    }
    for marker in [
        "current.§blue() }",
        "current.§blue()\nlet keep",
        "x, Red()).§blue()",
        "read(42).§blue()",
        "project(Blue()).§blue()",
        "(Red() + Red()).§blue()",
    ] {
        includes(&mut c, &uri, text, marker, "blue");
    }
    let help = c.call("textDocument/signatureHelp", spot(&uri, text, "read(§42)"));
    assert_eq!(
        help["signatures"][0]["parameters"][0]["label"], "n: int",
        "{help}"
    );
    c.finish();
}

#[test]
fn unfinished_nested_calls_retain_the_innermost_scope_and_bound_cycles() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let base =
        "class Leaf { fn available() -> int: 42 }\nfn recurse(value: any) -> any: recurse(value)\n";
    let text = format!("{base}fn show(items: [Leaf]) {{\n  let x = items[0]\n  print(x.");
    let uri = c.open(&root.path().join("main.u"), &text);
    includes(&mut c, &uri, &text, "print(x.§", "available");
    let text = format!("{base}fn show(items: [Leaf]) {{\n  print(items[0].\n}}\n");
    c.change(&uri, &text, 2);
    includes(&mut c, &uri, &text, "print(items[0].§", "available");
    let text = format!(
        "{base}let looped = recurse(Leaf())\nlooped.test()\nlet x = Leaf()\nx.available()\n"
    );
    c.change(&uri, &text, 3);
    let result = c.call("textDocument/completion", spot(&uri, &text, "looped.§test"));
    assert!(!labels(&result).contains(&"available"));
    includes(&mut c, &uri, &text, "x.§available", "available");
    c.finish();
}

#[test]
fn static_subclass_follows_constructor_bound_callbacks_and_inherited_methods() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("parents.py"),
        "class Base:\n    def inherited(self) -> int: return 2\n",
    )
    .unwrap();
    let source = concat!(
        "use python as bridge\nuse parents as host\n",
        "class Pixel { fn shade() -> int: 2 }\n",
        "fn initialize(receiver: any, /, *, size: int = 1) { receiver.inherited() }\n",
        "fn project(receiver: any, sample: Pixel, /) -> Pixel: sample\n",
        "let Child = bridge.subclass(\"Child\", host.Base, {\"__init__\": initialize, \"render\": project, \"__call__\": project})\n",
        "let instance = Child(size: 4)\n",
        "instance.inherited()\n",
        "instance.render(Pixel()).shade()\n",
        "instance(Pixel()).shade()\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("subclass.u"), source);
    assert_eq!(c.inspect("parents")["errors"], json!([]));
    for (marker, method) in [
        ("instance.§inherited", "inherited"),
        ("receiver.§inherited", "inherited"),
        ("instance.§render", "render"),
        ("render(Pixel()).§shade", "shade"),
        ("instance(Pixel()).§shade", "shade"),
    ] {
        includes(&mut c, &uri, source, marker, method);
    }
    for (marker, expected) in [
        ("size: §4", "size: int = 1"),
        ("render(§Pixel", "sample: Pixel"),
        ("instance(§Pixel", "sample: Pixel"),
    ] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        assert_eq!(
            help["signatures"][0]["parameters"],
            json!([{"label":expected}]),
            "{marker} {help}"
        );
    }
    for (marker, list) in [
        ("size: §4", "(*, size: int = 1)"),
        ("render(§Pixel", "(sample: Pixel, /)"),
    ] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        assert!(
            help["signatures"][0]["label"]
                .as_str()
                .is_some_and(|label| label.contains(list)),
            "{marker} {help}"
        );
    }
    let ctor = c.call(
        "textDocument/definition",
        spot(&uri, source, "Child(si§ze:"),
    );
    assert_eq!(ctor[0]["range"]["start"]["line"], 3, "{ctor}");
    let def = c.call(
        "textDocument/definition",
        spot(&uri, source, "instance.ren§der"),
    );
    assert_eq!(def[0]["range"]["start"]["line"], 4, "{def}");
    let inherited = c.call(
        "textDocument/definition",
        spot(&uri, source, "instance.inh§erited"),
    );
    assert_eq!(inherited[0]["uri"], file(&root.path().join("parents.py")));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let outline = c.sync(&uri);
    assert!(
        outline
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "Child" && s["kind"] == 5),
        "{outline}"
    );
    let classes = c.call(
        "textDocument/prepareTypeHierarchy",
        spot(&uri, source, "let Ch§ild ="),
    );
    assert_eq!(classes[0]["name"], "Child", "{classes}");
    let parents = c.call("typeHierarchy/supertypes", json!({"item":classes[0]}));
    assert_eq!(parents[0]["name"], "Base", "{parents}");
    let local = root.path().join("python.u");
    fs::write(
        &local,
        "pub fn subclass(name: str, base: any, methods: any) -> int: 2\n",
    )
    .unwrap();
    c.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri":file(&local),"type":1}]}),
    );
    let help = c.call("textDocument/signatureHelp", spot(&uri, source, "size: §4"));
    assert!(help.is_null(), "{help}");
    c.finish();
}

#[test]
fn generic_collections_do_not_merge_same_spelling_across_modules_or_unknowns() {
    let root = tempfile::tempdir().unwrap();
    for (module, method) in [("east", "east_only"), ("west", "west_only")] {
        fs::write(
            root.path().join(format!("{module}.u")),
            format!("pub class Tile {{ fn {method}() -> int: 1 }}\n"),
        )
        .unwrap();
    }
    fs::write(
        root.path().join("wraps.py"),
        r#"
from typing import Generic, TypeVar
T = TypeVar("T")
class Wrapper(Generic[T]):
    def __init__(self, value: T): self.value = value
    def unwrap(self) -> T: return self.value
def unknown(): pass
"#,
    )
    .unwrap();
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let source = concat!(
        "use wraps as w\nuse east as e\nuse west as z\n",
        "let a = w.Wrapper(e.Tile())\nlet b = w.Wrapper(z.Tile())\n",
        "let mixed = [a, b]\nlet unknown = [a, w.unknown()]\nlet same = [a, a]\n",
        "mixed[0].unwrap().missing()\nunknown[0].unwrap().missing()\nsame[0].unwrap().east_only()\n",
    );
    let uri = c.open(&root.path().join("generics.u"), source);
    assert_eq!(c.inspect("wraps")["errors"], json!([]));
    includes(
        &mut c,
        &uri,
        source,
        "same[0].unwrap().§east_only",
        "east_only",
    );
    for marker in ["mixed[0].unwrap().§missing", "unknown[0].unwrap().§missing"] {
        let items = c.call("textDocument/completion", spot(&uri, source, marker));
        assert!(
            !labels(&items)
                .iter()
                .any(|name| matches!(*name, "east_only" | "west_only")),
            "{marker} {items}"
        );
    }
    c.finish();
}

#[test]
fn typed_python_overloads_generics_iteration_and_nested_results() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    fs::write(
        root.path().join("shapes.py"),
        r#"from typing import Generic, TypeVar, overload, Iterator, Self, Literal
T = TypeVar("T")
class Tile:
    @classmethod
    def make(cls) -> Self: return cls()
    def tint(self) -> Self: return self
class Brush:
    def paint(self) -> Tile: return Tile()
class Box(Generic[T]):
    def __init__(self, item: T): self.item = item
    def get(self) -> T: return self.item
    def __iter__(self) -> Iterator[T]: yield self.item
    def __getitem__(self, index: int) -> T: return self.item
@overload
def pick(item: int) -> Brush: ...
@overload
def pick(item: str) -> Tile: ...
def pick(item):
    return Brush() if isinstance(item, int) else Tile()
@overload
def select(kind: Literal["small"]) -> Tile: ...
@overload
def select(kind: Literal["large"]) -> Brush: ...
def select(kind):
    return Brush() if kind == "large" else Tile()
"#,
    )
    .unwrap();
    let text = concat!(
        "use shapes as s\nlet palette = s.Box(s.pick(1))\n",
        "palette.get().paint().tint()\n",
        "palette[0].paint()\n",
        "for brush in palette { brush.paint() }\n",
        "let tile = s.pick(\"red\")\ntile.tint().tint()\n",
        "s.Tile.make().tint()\ns.select(\"large\").paint()\n",
        "s.select('small').tint()\ns.select(r'large').paint()\n",
        "s.select(\"\"\"large\"\"\").paint()\n",
    );
    let uri = c.open(&root.path().join("editor.u"), text);
    assert_eq!(c.inspect("shapes")["errors"], json!([]));
    for marker in ["get().§paint", "palette[0].§paint", "brush.§paint"] {
        includes(&mut c, &uri, text, marker, "paint");
    }
    for marker in ["paint().§tint", "tile.tint().§tint"] {
        includes(&mut c, &uri, text, marker, "tint");
    }
    let help = c.call(
        "textDocument/signatureHelp",
        spot(&uri, text, "s.pick(§\"red\")"),
    );
    assert_eq!(help["activeSignature"], 1, "{help}");
    includes(&mut c, &uri, text, "select(\"large\").§paint", "paint");
    includes(&mut c, &uri, text, "select('small').§tint", "tint");
    includes(&mut c, &uri, text, "select(r'large').§paint", "paint");
    includes(
        &mut c,
        &uri,
        text,
        "select(\"\"\"large\"\"\").§paint",
        "paint",
    );
    let bound = c.call(
        "textDocument/signatureHelp",
        spot(&uri, text, "make().tint(§)"),
    );
    assert_eq!(bound["signatures"][0]["parameters"], json!([]), "{bound}");
    let generic = c.call("textDocument/hover", spot(&uri, text, "palette.ge§t()"));
    assert!(
        generic["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Brush"),
        "{generic}"
    );
    c.finish();
}

#[test]
fn homogeneous_python_tuples_preserve_elements_without_claiming_a_length() {
    for suffix in ["pyi", "py"] {
        let root = tempfile::tempdir().unwrap();
        let file_path = root.path().join(format!("batches.{suffix}"));
        fs::write(
            &file_path,
            r#"from typing import Tuple, TypeVar, overload
T = TypeVar("T")
class Cell:
    def render(self) -> str: ...
class Other:
    def reset(self) -> int: ...
def row() -> tuple[Cell, ...]: ...
def grid() -> list[Tuple[Cell, ...]]: ...
def names() -> tuple[str, ...]: ...
def fixed() -> tuple[Cell, Other]: ...
def singleton() -> tuple[Cell]: ...
def empty() -> tuple[()]: ...
def untyped() -> tuple: ...
def first(values: tuple[T, ...]) -> T: ...
@overload
def expand() -> Cell: ...
@overload
def expand(x: Cell) -> Cell: ...
@overload
def expand(x: Cell, y: Other) -> Other: ...
def expand(*args): ...
"#,
        )
        .unwrap();
        let text = concat!(
            "use batches as b\n",
            "let cells = b.row()\n",
            "let rows = b.grid()\n",
            "let a, ...middle, z = cells\n",
            "a.render()\nmiddle[9].render()\nz.render()\n",
            "cells[37].render()\ncells[-9].render()\ncells[2:][1].render()\n",
            "rows[0][3].render()\n",
            "for cell in cells { cell.render() }\n",
            "for head, ...tail in rows { head.render()\ntail[0].render() }\n",
            "let names = b.names()\nfor name in names { name.upper() }\n",
            "names[-1].upper()\nnames[1].upper()\n",
            "b.first(cells).render()\nb.first(b.fixed()).unknown()\n",
            "b.expand(...cells).unknown()\n",
            "b.expand(...b.empty()).render()\nb.expand(...b.untyped()).unknown()\n",
            "b.expand(...b.singleton()).render()\nb.expand(...b.fixed()).reset()\n",
            "b.fixed()[1].reset()\n",
            "let mixed = [b.row(), b.singleton()]\nb.expand(...mixed[0]).unknown()\n",
        );
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let uri = c.open(&root.path().join("main.u"), text);
        assert_eq!(c.inspect("batches")["errors"], json!([]));
        for marker in [
            "a.§render",
            "middle[9].§render",
            "z.§render",
            "cells[37].§render",
            "cells[-9].§render",
            "cells[2:][1].§render",
            "rows[0][3].§render",
            "cell.§render",
            "head.§render",
            "tail[0].§render",
            "first(cells).§render",
            "expand(...b.empty()).§render",
            "expand(...b.singleton()).§render",
        ] {
            includes(&mut c, &uri, text, marker, "render");
        }
        for marker in ["name.§upper", "names[-1].§upper", "names[1].§upper"] {
            includes(&mut c, &uri, text, marker, "toUppercase");
        }
        for marker in ["expand(...b.fixed()).§reset", "fixed()[1].§reset"] {
            includes(&mut c, &uri, text, marker, "reset");
        }
        for marker in [
            "first(b.fixed()).§unknown",
            "expand(...cells).§unknown",
            "expand(...b.untyped()).§unknown",
            "expand(...mixed[0]).§unknown",
        ] {
            let items = c.call("textDocument/completion", spot(&uri, text, marker));
            assert!(
                !labels(&items)
                    .iter()
                    .any(|s| matches!(*s, "render" | "reset")),
                "{marker} {items}"
            );
        }
        for (marker, expected) in [
            ("let cel§ls =", "tuple[Cell, ...]"),
            ("let row§s =", "[tuple[Cell, ...]]"),
            ("let nam§es =", "tuple[str, ...]"),
            ("...mi§ddle", "[Cell]"),
        ] {
            let hover = c.call("textDocument/hover", spot(&uri, text, marker));
            assert!(
                hover["contents"]["value"]
                    .as_str()
                    .is_some_and(|v| v.contains(expected)),
                "{suffix} {marker} {hover}"
            );
        }
        let def = c.call(
            "textDocument/definition",
            spot(&uri, text, "cells[37].re§nder"),
        );
        assert_eq!(def[0]["uri"], file(&file_path), "{def}");
        assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
        c.finish();
    }
}

#[test]
fn homogeneous_python_overloads_compare_every_slot_and_preserve_arity() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("records.pyi"),
        r#"from typing import overload
class Numbers:
    def sum(self) -> int: ...
class Text:
    def join(self) -> str: ...
class Mixed:
    def unpack(self) -> int: ...
def labels() -> tuple[str, ...]: ...
@overload
def group(x: tuple[int, ...]) -> Numbers: ...
@overload
def group(x: tuple[str, ...]) -> Text: ...
@overload
def group(x: tuple[int, str]) -> Mixed: ...
@overload
def size(x: tuple[str]) -> Text: ...
@overload
def size(x: tuple[str, str]) -> Numbers: ...
"#,
    )
    .unwrap();
    let source = concat!(
        "use records as r\n",
        "r.group((1, 2, 3)).sum()\n",
        "r.group((1, \"a\")).unpack()\n",
        "r.group(r.labels()).join()\n",
        "r.size((\"a\",)).join()\n",
        "r.size((\"a\", \"b\")).sum()\n",
        "r.size(r.labels()).unknown()\n",
        "r.group((1, 2, \"a\")).unknown()\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("main.u"), source);
    assert_eq!(c.inspect("records")["errors"], json!([]));
    for (marker, expected) in [
        ("2, 3)).§sum", "sum"),
        ("1, \"a\")).§unpack", "unpack"),
        ("group(r.labels()).§join", "join"),
        ("\"a\",)).§join", "join"),
        ("\"a\", \"b\")).§sum", "sum"),
    ] {
        includes(&mut c, &uri, source, marker, expected);
    }
    for marker in ["size(r.labels()).§unknown", "1, 2, \"a\")).§unknown"] {
        let items = c.call("textDocument/completion", spot(&uri, source, marker));
        assert!(
            !labels(&items)
                .iter()
                .any(|s| matches!(*s, "sum" | "join" | "unpack")),
            "{marker} {items}"
        );
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn qualified_python_types_do_not_capture_local_or_package_namesakes() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("samples.pyi"),
        r#"import records as r
import builtins as b
from records import Row as External
class Row:
    def local(self) -> int: ...
class str:
    def fake(self) -> int: ...
def own() -> Row: ...
def one() -> External: ...
def batch() -> b.list[r.Row]: ...
def text() -> b.str: ...
def missing() -> unrelated.Row: ...
def missing_builtin() -> unrelated.str: ...
"#,
    )
    .unwrap();
    fs::write(
        root.path().join("records.pyi"),
        "class Row:\n    def read(self) -> int: ...\n",
    )
    .unwrap();
    let source = concat!(
        "use samples as s\nuse records\n",
        "s.own().local()\ns.one().read()\ns.batch()[0].read()\n",
        "s.text().upper()\ns.missing().unknown()\ns.missing_builtin().unknown()\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("main.u"), source);
    assert_eq!(c.inspect("samples")["errors"], json!([]));
    includes(&mut c, &uri, source, "own().§local", "local");
    includes(&mut c, &uri, source, "text().§upper", "toUppercase");
    for marker in [
        "one().§read",
        "batch()[0].§read",
        "missing().§unknown",
        "missing_builtin().§unknown",
    ] {
        let items = c.call("textDocument/completion", spot(&uri, source, marker));
        assert!(
            !labels(&items)
                .iter()
                .any(|s| matches!(*s, "local" | "read" | "fake" | "toUppercase")),
            "{marker} {items}"
        );
    }
    let status = c.call("u/pythonStatus", json!({"uri":uri}));
    assert_eq!(status["loaded"], json!(["samples"]), "{status}");
    assert_eq!(c.inspect("records")["errors"], json!([]));
    for marker in ["one().§read", "batch()[0].§read"] {
        includes(&mut c, &uri, source, marker, "read");
    }
    let def = c.call("textDocument/definition", spot(&uri, source, "one().re§ad"));
    assert_eq!(
        def[0]["uri"],
        file(&root.path().join("records.pyi")),
        "{def}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn qualified_python_types_recognize_renamed_reexports_by_their_defining_path() {
    for suffix in ["py", "pyi"] {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("dataset");
        fs::create_dir(&package).unwrap();
        let row = package.join(format!("rows.{suffix}"));
        fs::write(
            &row,
            r#"from __future__ import annotations
class Row:
    def read(self) -> int: ...
    def clone(self) -> Row: ...
    def group(self) -> list["Row"]: ...
    @property
    def parent(self) -> Row: ...
"#,
        )
        .unwrap();
        fs::write(
            package.join(format!("__init__.{suffix}")),
            r#"from .rows import Row as Record
from .rows import Row as SecondRecord
class Row:
    def local(self) -> int: ...
def make() -> "dataset.rows.Row": ...
def unknown() -> "dataset.unseen.Row": ...
"#,
        )
        .unwrap();
        fs::write(
            root.path().join("transforms.pyi"),
            r#"from typing import overload
def restore() -> dataset.rows.Row: ...
def lost() -> dataset.unseen.Row: ...
@overload
def identity(x: dataset.Row) -> dataset.Row: ...
@overload
def identity(x: dataset.Record) -> dataset.Record: ...
"#,
        )
        .unwrap();
        let source = concat!(
            "use dataset\nuse transforms\n",
            "dataset.Row().local()\ndataset.Record().read()\ndataset.make().read()\n",
            "let copy = dataset.Record().clone()\n",
            "copy.read()\ncopy.group()[0].read()\ncopy.parent.read()\n",
            "transforms.identity(dataset.SecondRecord()).read()\n",
            "transforms.identity(dataset.Row()).local()\n",
            "transforms.restore().read()\n",
            "dataset.unknown().unresolved()\ntransforms.lost().unresolved()\n",
        );
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let uri = c.open(&root.path().join("main.u"), source);
        for module in ["dataset", "transforms"] {
            assert_eq!(c.inspect(module)["errors"], json!([]));
        }
        includes(&mut c, &uri, source, "Row().§local", "local");
        includes(
            &mut c,
            &uri,
            source,
            "identity(dataset.Row()).§local",
            "local",
        );
        let signature = c.call(
            "textDocument/signatureHelp",
            spot(&uri, source, "identity(§dataset.SecondRecord()"),
        );
        assert_eq!(signature["activeSignature"], 1, "{suffix} {signature}");
        for marker in [
            "Record().§read",
            "make().§read",
            "restore().§read",
            "copy.§read",
            "copy.group()[0].§read",
            "copy.parent.§read",
            "SecondRecord()).§read",
        ] {
            includes(&mut c, &uri, source, marker, "read");
            let items = c.call("textDocument/completion", spot(&uri, source, marker));
            assert!(
                !labels(&items).contains(&"local"),
                "{suffix} {marker} {items}"
            );
        }
        let location = c.call(
            "textDocument/typeDefinition",
            spot(&uri, source, "co§py.read"),
        );
        assert_eq!(location[0]["uri"], file(&row), "{suffix} {location}");
        let hover = c.call("textDocument/hover", spot(&uri, source, "let co§py ="));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|text| text.contains("Record")),
            "{suffix} {hover}"
        );
        for marker in ["unknown().§unresolved", "lost().§unresolved"] {
            let items = c.call("textDocument/completion", spot(&uri, source, marker));
            assert!(
                !labels(&items)
                    .iter()
                    .any(|s| matches!(*s, "local" | "read")),
                "{suffix} {marker} {items}"
            );
        }
        let def = c.call(
            "textDocument/definition",
            spot(&uri, source, "restore().re§ad"),
        );
        assert_eq!(def[0]["uri"], file(&row), "{def}");
        assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
        c.finish();
    }
}

#[test]
fn python_overloads_rank_class_identity_across_aliases_and_nested_types() {
    for suffix in ["pyi", "py"] {
        let root = tempfile::tempdir().unwrap();
        for name in ["a", "b", "unrelated"] {
            fs::write(
                root.path().join(format!("{name}.{suffix}")),
                "class Row: ...\n",
            )
            .unwrap();
        }
        let api = root.path().join(format!("api.{suffix}"));
        let declarations = r#"from __future__ import annotations
from typing import overload, Optional
from a import Row as A
from b import Row as B
class OutputA:
    def first(self) -> str: ...
class OutputB:
    def second(self) -> int: ...
@overload
def pick(x: A) -> OutputA: ...
@overload
def pick(x: B) -> OutputB: ...
def pick(x): ...
@overload
def batch(x: list[A]) -> OutputA: ...
@overload
def batch(x: list[B]) -> OutputB: ...
def batch(x): ...
@overload
def maybe(x: Optional[A]) -> OutputA: ...
@overload
def maybe(x: Optional[B]) -> OutputB: ...
def maybe(x): ...
"#;
        let file_text = if suffix == "pyi" {
            declarations
                .lines()
                .filter(|line| !line.ends_with("(x): ..."))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            declarations.to_string()
        };
        fs::write(&api, &file_text).unwrap();
        let source = concat!(
            "use a\nuse b\nuse unrelated\nuse api\n",
            "class Row {}\nlet one = api.pick(a.Row())\nlet two = api.pick(b.Row())\n",
            "one.first()\ntwo.second()\n",
            "api.batch([a.Row()]).first()\napi.batch([b.Row()]).second()\n",
            "api.maybe(b.Row()).second()\n",
            "api.pick(unrelated.Row()).unknown()\napi.pick(Row()).unknown()\n",
        );
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let uri = c.open(&root.path().join("main.u"), source);
        for name in ["api", "b", "unrelated", "a"] {
            assert_eq!(c.inspect(name)["errors"], json!([]));
        }
        for (marker, expected) in [
            ("one.§first", "first"),
            ("two.§second", "second"),
            ("[a.Row()]).§first", "first"),
            ("[b.Row()]).§second", "second"),
            ("maybe(b.Row()).§second", "second"),
        ] {
            includes(&mut c, &uri, source, marker, expected);
        }
        for marker in ["unrelated.Row()).§unknown", "pick(Row()).§unknown"] {
            let items = c.call("textDocument/completion", spot(&uri, source, marker));
            assert!(
                !labels(&items)
                    .iter()
                    .any(|name| matches!(*name, "first" | "second")),
                "{suffix} {marker} {items}"
            );
        }
        for (marker, expected) in [("pick(§a.Row()", 0), ("pick(§b.Row()", 1)] {
            let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
            assert_eq!(
                help["activeSignature"], expected,
                "{suffix} {marker} {help}"
            );
        }
        for (marker, name) in [("on§e.first", "OutputA"), ("tw§o.second", "OutputB")] {
            let location = c.call("textDocument/typeDefinition", spot(&uri, source, marker));
            let line = file_text
                .lines()
                .position(|s| s == format!("class {name}:"))
                .unwrap();
            assert_eq!(location[0]["uri"], file(&api), "{suffix} {location}");
            assert_eq!(
                location[0]["range"]["start"]["line"], line,
                "{suffix} {location}"
            );
        }
        assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
        c.finish();
    }
}

#[test]
fn python_fixed_tuple_subclasses_keep_their_name_members_and_slots() {
    let types = r#"from typing import Callable
class Row:
    def label(self) -> str: ...
class Score:
    def show(self) -> str: ...
class Pair(tuple[Row, Score]):
    def describe(self) -> str: ...
class Twin(tuple[Row, Row]): ...
class Custom(tuple[Row, Score]):
    def __getitem__(self, n: int) -> str: ...
def pair() -> Pair: ...
def twins() -> Twin: ...
def custom() -> Custom: ...
def last[T](p: tuple[Row, T]) -> T: ...
def apply[T, R](entry: T, result: Score, callback: Callable[[T], R]) -> R: ...
"#;
    let source = concat!(
        "use results as r\n",
        "let pair = r.pair()\n",
        "pair.describe()\n",
        "let (row, score) = pair\n",
        "row.label()\n",
        "score.show()\n",
        "pair[0].label()\n",
        "pair[-1].show()\n",
        "r.last(pair).show()\n",
        "r.apply(...pair, |x| x.label()).upper()\n",
        "for sample in r.twins() { sample.label() }\n",
        "r.custom()[0].upper()\n",
        "for unknown in pair { unknown.missing() }\n",
    );
    for suffix in ["pyi", "py"] {
        let root = tempfile::tempdir().unwrap();
        let module = root.path().join(format!("results.{suffix}"));
        fs::write(&module, types).unwrap();
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let uri = c.open(&root.path().join("main.u"), source);
        assert_eq!(c.inspect("results")["errors"], json!([]));
        for (marker, expected) in [
            ("pair.§describe", "describe"),
            ("row.§label", "label"),
            ("score.§show", "show"),
            ("pair[0].§label", "label"),
            ("pair[-1].§show", "show"),
            ("last(pair).§show", "show"),
            ("x.§label", "label"),
            ("x.label()).§upper", "toUppercase"),
            ("sample.§label", "label"),
            ("custom()[0].§upper", "toUppercase"),
        ] {
            includes(&mut c, &uri, source, marker, expected);
        }
        let ty = c.call(
            "textDocument/typeDefinition",
            spot(&uri, source, "let pa§ir"),
        );
        assert_eq!(ty[0]["uri"], file(&module), "{suffix}: {ty}");
        assert_eq!(ty[0]["range"]["start"]["line"], 5, "{suffix}: {ty}");
        let label = c.call("textDocument/hover", spot(&uri, source, "let pa§ir"));
        assert!(
            label["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("pair: Pair"),
            "{label}"
        );
        let mixed = c.call(
            "textDocument/completion",
            spot(&uri, source, "unknown.§missing"),
        );
        assert!(
            !labels(&mixed)
                .iter()
                .any(|s| matches!(*s, "label" | "show")),
            "{mixed}"
        );
        assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
        c.finish();
    }
}

#[test]
fn python_external_tuple_layouts_and_documented_returns_do_not_request_imports() {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("dataset");
    fs::create_dir(&package).unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from typing import overload
from . import results
class Row:
    def label(self) -> str: ...
class Score:
    def show(self) -> str: ...
def best() -> 'dataset.results.Pair': ...
@overload
def select(x: int) -> 'dataset.results.Pair': ...
@overload
def select(x: str) -> Row: ...
def select(x): ...
def documented(x):
    """documented(x) -> (Score, Row)"""
def explicit(x) -> Row:
    """explicit(x) -> (Score, Row)"""
def conflict(x):
    """conflict(x) -> (Score, Row)

    conflict(x, y) -> (Row, Row)"""
"#,
    )
    .unwrap();
    fs::write(package.join("results.py"), "class Pair(tuple): pass\n").unwrap();
    fs::write(
        package.join("results.pyi"),
        "from dataset import Row, Score\nclass Pair(tuple[Row, Score]): ...\n",
    )
    .unwrap();
    let source = concat!(
        "use dataset as d\n",
        "let pair = d.best()\n",
        "let (entry, weight) = pair\n",
        "entry.label()\n",
        "weight.show()\n",
        "pair[1].show()\n",
        "d.select(1)[0].label()\n",
        "d.select(\"s\").label()\n",
        "let (score, document) = d.documented(1)\n",
        "score.show()\n",
        "document.label()\n",
        "d.explicit(1).label()\n",
        "d.explicit(1)[0].unknown()\n",
        "d.conflict(1)[0].unknown()\n",
        "fn uncertain(x: any) { d.select(x)[0].unknown() }\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("main.u"), source);
    assert_eq!(c.inspect("dataset")["errors"], json!([]));
    for marker in [
        "entry.§label",
        "select(1)[0].§label",
        "select(\"s\").§label",
        "document.§label",
        "explicit(1).§label",
    ] {
        includes(&mut c, &uri, source, marker, "label");
    }
    for marker in ["weight.§show", "pair[1].§show", "score.§show"] {
        includes(&mut c, &uri, source, marker, "show");
    }
    for marker in [
        "explicit(1)[0].§unknown",
        "conflict(1)[0].§unknown",
        "select(x)[0].§unknown",
    ] {
        let items = c.call("textDocument/completion", spot(&uri, source, marker));
        assert!(
            !labels(&items)
                .iter()
                .any(|s| matches!(*s, "label" | "show")),
            "{marker}: {items}"
        );
    }
    let hint = c.call("textDocument/hover", spot(&uri, source, "d.docu§mented"));
    assert!(
        hint["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Estimated return type"),
        "{hint}"
    );
    let status = c.call("u/pythonStatus", json!({"uri":uri}));
    assert_eq!(status["loaded"], json!(["dataset"]), "{status}");
    assert_eq!(status["pending"], json!([]));
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn python_nullable_generic_inputs_bind_only_one_non_null_alternative() {
    let source = concat!(
        "use samples as s\n",
        "let row = s.Row()\n",
        "let pack = s.Pack(row)\n",
        "pack.copy().get().label()\n",
        "s.modern(row).label()\n",
        "s.legacy(row).label()\n",
        "s.reverse(row).label()\n",
        "s.old(row).label()\n",
        "s.nested([row]).label()\n",
        "s.element([row]).label()\n",
        "s.collect(pack).label()\n",
        "s.text(\"word\").upper()\n",
        "s.multiple(row).unknown()\n",
        "s.conflict(row, s.Other()).unknown()\n",
        "s.conflict((), row).label()\n",
        "s.conflict(row, ()).label()\n",
        "let absent = s.Pack(())\n",
        "s.convert(row, |entry| entry.label()).upper()\n",
    );
    let declarations = r#"from __future__ import annotations
from dataclasses import dataclass
from typing import Callable, Iterable, Optional, Self, Union
class Row:
    def label(self) -> str: ...
class Other:
    def different(self) -> int: ...
@dataclass(frozen=True)
class Pack[T]:
    data: T | None
    def get(self) -> T: ...
    def copy(self) -> Self: ...
def modern[T](x: T | None) -> T: ...
def legacy[T](x: Union[T, None]) -> T: ...
def reverse[T](x: None | T) -> T: ...
def old[T](x: Optional[T]) -> T: ...
def nested[T](x: list[T | None]) -> T: ...
def element[T](x: list[T] | None) -> T: ...
def collect[T](x: Pack[T] | None) -> T: ...
def text[T](x: Iterable[T] | None) -> T: ...
def multiple[T](x: T | Other | None) -> T: ...
def conflict[T](x: T | None, y: Union[T, None]) -> T: ...
def convert[T, R](x: T | None, f: Callable[[T], R | None]) -> R: ...
"#;
    for suffix in ["pyi", "py"] {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join(format!("samples.{suffix}")), declarations).unwrap();
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let uri = c.open(&root.path().join("nullable.u"), source);
        assert_eq!(c.inspect("samples")["errors"], json!([]));
        for marker in [
            "copy().get().§label",
            "modern(row).§label",
            "legacy(row).§label",
            "reverse(row).§label",
            "old(row).§label",
            "nested([row]).§label",
            "element([row]).§label",
            "collect(pack).§label",
            "conflict((), row).§label",
            "conflict(row, ()).§label",
            "entry.§label",
        ] {
            includes(&mut c, &uri, source, marker, "label");
        }
        includes(&mut c, &uri, source, "text(\"word\").§upper", "toUppercase");
        includes(&mut c, &uri, source, "entry.label()).§upper", "toUppercase");
        let hover = c.call("textDocument/hover", spot(&uri, source, "let pa§ck"));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("Pack<Row>"),
            "{suffix}: {hover}"
        );
        for marker in ["multiple(row).§unknown", "Other()).§unknown"] {
            let choices = c.call("textDocument/completion", spot(&uri, source, marker));
            assert!(
                !labels(&choices)
                    .iter()
                    .any(|s| matches!(*s, "label" | "different")),
                "{suffix}: {choices}"
            );
        }
        let absent = c.call("textDocument/hover", spot(&uri, source, "let ab§sent"));
        assert!(
            absent["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("Pack<any>"),
            "{suffix}: {absent}"
        );
        assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
        c.finish();
    }
}

#[test]
fn python_callable_context_from_live_signatures() {
    check_python_callbacks("py");
}

#[test]
fn python_callable_context_from_static_declarations() {
    check_python_callbacks("pyi");
}

fn check_python_callbacks(suffix: &str) {
    let root = tempfile::tempdir().unwrap();
    let module = root.path().join(format!("pipelines.{suffix}"));
    fs::write(
        &module,
        r#"from typing import Callable as Transform, TypeVar, Generic
import collections.abc as protocol
T = TypeVar("T")
R = TypeVar("R")
class Score:
    def show(self) -> str: ...
class Row:
    def score(self) -> Score: ...
class Batch(Generic[T]):
    def __init__(self, item: T) -> None: ...
    def visit(self, f: Transform[[T], R]) -> R: ...
class Visitor:
    def __call__(self, transform: Transform[[Row], Score]) -> Score: ...
def feed(transform: Transform[[Row, str], Score], /) -> Score: ...
def indexed(rows: protocol.Iterable[T], *, visit: Transform[[T], R]) -> list[R]: ...
def predicate(*, check: Transform[[str], bool] | None = None) -> None: ...
def hooks(*before: Transform[[Row], Score], **after: Transform[[Row], Score]) -> None: ...
def lookup(item: T) -> protocol.Callable[[str], T]: ...
def paired() -> Transform[[int, str], Row]: ...
def factory() -> Transform[[Transform[[Row], Score]], Score]: ...
def dynamic() -> Transform[..., Row]: ...
def no_args() -> Transform[[], Row]: ...
def pair() -> tuple[Row,int]: ...
def many() -> tuple[Row,...]: ...
def process(item: T, n: int, op: Transform[[T], R]) -> R: ...
def adapter() -> Transform[[int, Transform[[Row], Score]], Score]: ...
"#,
    )
    .unwrap();
    let source = concat!(
        "use pipelines as p\n",
        "class Row { fn unrelated() -> int: 1 }\n",
        "p.feed(|record, tag| { tag.lower()\nrecord.score() })\n",
        "let rows = [p.Row()]\n",
        "let scores = p.indexed(rows, visit: |cell| cell.score())\n",
        "scores[0].show()\n",
        "let labels = {\"train\": p.Row()}\n",
        "p.indexed(labels, visit: |key| key.upper())[0].lower()\n",
        "let batch = p.Batch(p.Row())\n",
        "batch.visit(|entry| entry.score()).show()\n",
        "p.Batch.visit(batch, |member| member.score()).show()\n",
        "p.Visitor()(|item| item.score())\n",
        "p.predicate(check: |line| line.startswith(\"x\"))\n",
        "p.hooks(|first| first.score(), |next| next.score(), final: |last| last.score())\n",
        "let lookup = p.lookup(p.Row())\n",
        "lookup(\"example\").score()\n",
        "p.paired()(1, \"test\").score()\n",
        "p.factory()(|inner| inner.score()).show()\n",
        "let dynamic = p.dynamic()\ndynamic(1, 2, key: 3).score()\n",
        "let no_args = p.no_args()\nno_args().score()\n",
        "let pair = p.pair()\n",
        "p.process(...pair, |fixed| fixed.score()).show()\n",
        "p.process(...(p.Row(), 1), |tupled| tupled.score()).show()\n",
        "p.process(...[p.Row(), 1], op: |single| single.score()).show()\n",
        "p.process(...:{\"item\": p.Row(), \"n\": 1}, op: |named| named.score()).show()\n",
        "p.Batch.visit(...[batch], |bound| bound.score()).show()\n",
        "p.adapter()(...[1], |nested| nested.score()).show()\n",
        "p.process(...p.many(), op: |uncertain| uncertain.unknown())\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("callbacks.u"), source);
    assert_eq!(c.inspect("pipelines")["errors"], json!([]));
    for marker in [
        "record.§score",
        "cell.§score",
        "entry.§score",
        "member.§score",
        "item.§score",
        "first.§score",
        "next.§score",
        "last.§score",
        "example\").§score",
        "inner.§score",
        "key: 3).§score",
        "no_args().§score",
        "fixed.§score",
        "tupled.§score",
        "single.§score",
        "named.§score",
        "bound.§score",
        "nested.§score",
    ] {
        includes(&mut c, &uri, source, marker, "score");
    }
    for marker in [
        "scores[0].§show",
        "entry.score()).§show",
        "member.score()).§show",
        "inner.score()).§show",
        "fixed.score()).§show",
        "tupled.score()).§show",
        "single.score()).§show",
        "named.score()).§show",
        "bound.score()).§show",
        "nested.score()).§show",
    ] {
        includes(&mut c, &uri, source, marker, "show");
    }
    includes(&mut c, &uri, source, "tag.§lower", "toLowercase");
    includes(&mut c, &uri, source, "key.§upper", "toUppercase");
    let dynamic = c.call(
        "textDocument/completion",
        spot(&uri, source, "uncertain.§unknown"),
    );
    assert!(!labels(&dynamic).contains(&"score"), "{dynamic}");
    includes(&mut c, &uri, source, "upper())[0].§lower", "toLowercase");
    includes(&mut c, &uri, source, "line.§startswith", "startsWith");
    for (marker, signature, active) in [
        ("lookup(§\"example\")", "fn(str) -> Row", Some((0, "str"))),
        (
            "paired()(1, §\"test\")",
            "fn(int, str) -> Row",
            Some((1, "str")),
        ),
        ("dynamic(1, §2", "Callable[..., Row]", None),
        ("no_args(§).score", "fn() -> Row", None),
    ] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        let first = &help["signatures"][0];
        assert_eq!(first["label"], signature, "{marker} {help}");
        if let Some((slot, label)) = active {
            assert_eq!(first["parameters"][slot]["label"], label, "{help}");
            assert_eq!(first["activeParameter"], slot, "{help}");
            assert_eq!(help["activeParameter"], slot, "{help}");
        } else {
            assert_eq!(first["parameters"], json!([]), "{help}");
            assert!(help.get("activeParameter").is_none(), "{help}");
        }
    }
    for (marker, expected) in [
        ("|rec§ord,", "record: Row"),
        ("|ce§ll|", "cell: Row"),
        ("|lin§e|", "line: str"),
        ("let sco§res =", "[Score]"),
        ("let look§up =", "fn(str) -> Row"),
        ("let dy§namic =", "Callable[..., Row]"),
        ("let no_ar§gs =", "fn() -> Row"),
    ] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|v| v.contains(expected)),
            "{suffix} {marker} {hover}"
        );
    }
    let position = spot(&uri, source, "|cell§|");
    let hints = c.call("textDocument/inlayHint", at(&uri, 0, 0));
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| hint["position"] == position["position"] && hint["label"] == ": Row"),
        "{hints}"
    );
    let def = c.call("textDocument/definition", spot(&uri, source, "cell.sco§re"));
    assert_eq!(def[0]["uri"], file(&module), "{def}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = "use pipelines as p\np.indexed([p.Row()], visit: |row| row.)";
    c.change(&uri, partial, 2);
    includes(&mut c, &uri, partial, "row| row.§", "score");
    c.finish();
}

#[test]
fn python_callable_unresolved_inputs_do_not_gain_fictitious_members() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("hooks.pyi"),
        r#"from typing import Callable, Any, overload
class Row:
    def visit(self) -> int: ...
class Other:
    def feed(self) -> int: ...
type Hook = Callable[[Row], int]
def named(*, cb: Hook) -> int: ...
def arbitrary(cb: Callable[..., Row]) -> int: ...
def either(cb: Hook | Callable[[Other], int]) -> int: ...
def apply[T](cb: Callable[[T], int]) -> int: ...
def pair[T](left: T, right: T, cb: Callable[[T], int]) -> int: ...
@overload
def choose(cb: Callable[[Row], int]) -> int: ...
@overload
def choose(cb: Callable[[Other], int]) -> int: ...
def labels(*values: Any, callback: Hook) -> int: ...
def factory() -> Callable[..., Row]: ...
"#,
    )
    .unwrap();
    let source = concat!(
        "use hooks as h\n",
        "h.named(cb: |known| known.visit())\n",
        "h.named(cb: |raw: any| raw.unknown())\n",
        "h.named(cb: |a, b| a.unknown())\n",
        "h.arbitrary(|free| free.unknown())\n",
        "h.either(|choice| choice.unknown())\n",
        "h.apply(|unbound| unbound.unknown())\n",
        "h.pair(h.Row(), h.Other(), |mixed| mixed.unknown())\n",
        "h.pair(h.Row(), h.Row(), |same| same.visit())\n",
        "h.choose(|overload| overload.unknown())\n",
        "let source: any = [1]\n",
        "h.labels(...source, callback: |spread| spread.unknown())\n",
        "h.factory()(|nested| nested.unknown()).visit()\n",
    );
    let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
    let uri = c.open(&root.path().join("callbacks.u"), source);
    assert_eq!(c.inspect("hooks")["errors"], json!([]));
    includes(&mut c, &uri, source, "known.§visit", "visit");
    includes(&mut c, &uri, source, "same.§visit", "visit");
    includes(&mut c, &uri, source, "nested.unknown()).§visit", "visit");
    for marker in [
        "raw.§unknown",
        "b| a.§unknown",
        "free.§unknown",
        "choice.§unknown",
        "unbound.§unknown",
        "mixed.§unknown",
        "overload.§unknown",
        "spread.§unknown",
        "nested.§unknown",
    ] {
        let items = c.call("textDocument/completion", spot(&uri, source, marker));
        assert!(
            !labels(&items)
                .iter()
                .any(|s| matches!(*s, "visit" | "feed")),
            "{marker} {items}"
        );
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn python_as_function_keeps_bindings_receivers_and_type_arguments() {
    let root = tempfile::tempdir().unwrap();
    let mut c = Client::start(root.path(), json!({}));
    let source = concat!(
        "use python\n",
        "class Row { fn report() -> int: 2 }\n",
        "fn choose<T>(value: T, /, *, copies: int = 1) -> T: value\n",
        "class Pipeline { fn score(record: Row, *, scale: int) -> Row: record }\n",
        "let pick = python.as_function(choose)\n",
        "pick(Row(), copies: 2).report()\n",
        "let probe = python.as_function(Pipeline().score)\n",
        "probe(Row(), scale: 3).report()\n",
        "fn as_function(f: any) -> int: 1\n",
        "let other = as_function(choose)\n",
    );
    let uri = c.open(&root.path().join("adapt.u"), source);
    for (call, member, parameter) in [
        ("copies: §2", "copies: 2).§report", "copies: int"),
        ("scale: §3", "scale: 3).§report", "scale: int"),
    ] {
        includes(&mut c, &uri, source, member, "report");
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, call));
        assert_eq!(help["activeParameter"], 1, "{help}");
        let fields = &help["signatures"][0]["parameters"];
        assert_eq!(fields.as_array().unwrap().len(), 2, "{help}");
        assert!(
            fields[1]["label"]
                .as_str()
                .is_some_and(|s| s.starts_with(parameter)),
            "{help}"
        );
    }
    let hover = c.call("textDocument/hover", spot(&uri, source, "let oth§er"));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("other: int")),
        "{hover}"
    );
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn selected_python_adapters_preserve_required_slots_binding_and_ambiguity() {
    let root = tempfile::tempdir().unwrap();
    let source = concat!(
        "use python as py\n",
        "class Row { fn report() -> int: 2 }\n",
        "fn choose<T>(ignored: int, x: T, /, scale: int = 1, *, gate: bool = true) -> T: x\n",
        "fn apply<T,R>(entry: T, threshold: int, callback: fn(T) -> R) -> R: callback(entry)\n",
        "class Pipeline { fn score(x: Row, rate: int, *, gate: bool = true) -> Row: x }\n",
        "let pick = py.as_function(choose, inputs: [\"x\", \"gate\"], bind: {\"ignored\": 0})\n",
        "pick(Row(), gate: true).report()\n",
        "let adapt = py.as_function(apply, bind: {\"threshold\": 5}, inputs: (\"entry\", \"callback\"))\n",
        "adapt(Row(), |item| { item.report(); item }).report()\n",
        "let model = py.as_function(Pipeline().score, inputs: [\"x\", \"gate\"], bind: {\"rate\": 3})\n",
        "model(Row(), gate: false).report()\n",
        "let bound = py.as_function(choose, inputs: [], bind: {\"ignored\": 0, \"x\": Row()})\n",
        "bound().report()\n",
        "let operation = |value: Row, skipped: int| value\n",
        "let single = py.as_function(operation, inputs: (\"value\",), bind: {\"skipped\": 1})\n",
        "single(Row()).report()\n",
        "pick\n",
        "pick(Row(), scale: 9)\n",
        "fn shadow() { let choose = py.as_function(choose, inputs: [\"x\"], bind: {\"ignored\": 0}); choose(Row()).report() }\n",
        "let names = [\"x\"]\n",
        "let dynamic = py.as_function(choose, inputs: names, bind: {\"ignored\": 0})\n",
        "dynamic(Row()).unknown()\n",
        "let overlap = py.as_function(choose, inputs: [\"x\"], bind: {\"x\": Row(), \"ignored\": 1})\n",
        "overlap(Row()).unknown()\n",
        "let omitted = py.as_function(choose, inputs: [\"x\"])\n",
        "omitted(Row()).unknown()\n",
        "let reversed = py.as_function(choose, inputs: [\"x\", \"ignored\"])\n",
        "reversed(Row(), 0).unknown()\n",
        "let duplicate = py.as_function(choose, inputs: [\"x\", \"x\"], bind: {\"ignored\": 0})\n",
        "duplicate(Row(), Row()).unknown()\n",
        "let unknown = py.as_function(choose, inputs: [\"x\"], bind: {\"ignored\": 0, \"missing\": 1})\n",
        "unknown(Row()).unknown()\n",
        "fn variadic(x: Row, *args: int) -> Row: x\n",
        "let many = py.as_function(variadic, inputs: [\"x\"])\n",
        "many(Row()).unknown()\n",
        "fn defaulted(a: int = 1, b: Row = Row(), /) -> Row: b\n",
        "let gap = py.as_function(defaulted, inputs: [\"b\"])\n",
        "gap(Row()).unknown()\n",
        "let generated = py.as_function(choose, inputs: [\"x\" for entry in names], bind: {\"ignored\": 0})\n",
        "generated(Row()).unknown()\n",
        "fn reserved(__debug__: Row) -> Row: __debug__\n",
        "let keyword = py.as_function(reserved, inputs: [\"__debug__\"])\n",
        "keyword(Row()).unknown()\n",
        "fn original(rate: int = 1) -> int: rate\n",
        "let unchanged = py.as_function(original, inputs: ())\n",
        "unchanged(1)\n",
    );
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    );
    let uri = c.open(&root.path().join("selected.u"), source);
    for marker in [
        "gate: true).§report",
        "item.§report",
        "item }).§report",
        "gate: false).§report",
        "bound().§report",
        "single(Row()).§report",
        "choose(Row()).§report",
    ] {
        includes(&mut c, &uri, source, marker, "report");
    }
    for (marker, first) in [("gate: §true", "x: T"), ("gate: §false", "x: Row")] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        assert_eq!(help["activeParameter"], 1, "{help}");
        let fields = help["signatures"][0]["parameters"].as_array().unwrap();
        assert_eq!(fields.len(), 2, "{help}");
        assert_eq!(fields[0]["label"], first, "{help}");
        assert_eq!(fields[1]["label"], "gate: bool", "{help}");
    }
    let zero = c.call("textDocument/signatureHelp", spot(&uri, source, "bound(§)"));
    assert_eq!(zero["signatures"][0]["parameters"], json!([]), "{zero}");
    let hover = c.call("textDocument/hover", spot(&uri, source, "let pi§ck"));
    let label = hover["contents"]["value"].as_str().unwrap();
    assert!(label.contains("(x: T, /, *, gate: bool) -> T"), "{hover}");
    let keywords = c.call(
        "textDocument/completion",
        spot(&uri, source, "pick(Row(), §gate"),
    );
    let offered = labels(&keywords);
    assert!(
        offered.contains(&"gate:")
            && !offered.contains(&"scale:")
            && !offered.contains(&"ignored:"),
        "{offered:?}"
    );
    let choices = c.call("textDocument/completion", spot(&uri, source, "pi§ck\n"));
    let pick = choices["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["label"] == "pick")
        .unwrap();
    assert_eq!(
        pick["insertText"], "pick(${1:x}, gate: ${2:gate})$0",
        "{pick}"
    );
    let definition = c.call("textDocument/definition", spot(&uri, source, "ga§te: true"));
    assert_eq!(definition[0]["range"]["start"]["line"], 2, "{definition}");
    let gate = c.call("textDocument/hover", spot(&uri, source, "ga§te: true"));
    assert_eq!(gate["contents"]["value"], "```u\ngate: bool\n```", "{gate}");
    let original = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "unchanged(§1"),
    );
    assert_eq!(
        original["signatures"][0]["parameters"][0]["label"], "rate: int = 1",
        "{original}"
    );
    let hidden = c.call("textDocument/definition", spot(&uri, source, "sca§le: 9"));
    assert!(hidden.is_null(), "{hidden}");
    let hint = c.call(
        "textDocument/inlayHint",
        json!({"textDocument":{"uri":uri},"range":range(6,0,32)}),
    );
    assert!(
        hint.as_array().unwrap().iter().any(|h| h["label"] == "x:"),
        "{hint}"
    );
    let shadow = c.call(
        "textDocument/signatureHelp",
        spot(&uri, source, "choose(§Row()"),
    );
    assert_eq!(
        shadow["signatures"][0]["parameters"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{shadow}"
    );
    for name in [
        "dynamic",
        "overlap",
        "omitted",
        "reversed",
        "duplicate",
        "unknown",
        "many",
        "gap",
        "generated",
        "keyword",
    ] {
        let result = c.call(
            "textDocument/signatureHelp",
            spot(&uri, source, &format!("{name}(§Row")),
        );
        assert!(result.is_null(), "{name}: {result}");
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn generic_interface_constructors_bind_callbacks_and_preserve_imported_results_during_edits() {
    let root = tempfile::tempdir().unwrap();
    let interface = root.path().join("pairs.ui");
    fs::write(
        &interface,
        r#"module pairs
class Row {
    fn init(key: str) -> ()
    fn label() -> str
}
class Tag {
    fn init(key: str) -> ()
    fn score() -> int
}
class Stage<T, R> {
    fn init(row: T, op: fn(T) -> R) -> ()
    fn input() -> T
    fn output() -> R
    fn map<S>(op: fn(R) -> S) -> Stage<T, S>
}
fn to_tag(x: Row) -> Tag
"#,
    )
    .unwrap();
    let base = concat!(
        "use pairs as api\n",
        "use pairs.{Row as Entry, Tag as Label, Stage as Model, to_tag as convert}\n",
        "class Row { fn unrelated() -> int: 1 }\n",
        "class Tag { fn unrelated() -> int: 2 }\n",
        "fn named(value: Entry) -> Label: Label(value.label())\n",
        "let row = Entry(\"x\")\n",
    );
    let source = format!(
        "{base}{}",
        concat!(
            "let stage = Model(row, |x| x.label())\n",
            "stage.input().label()\nstage.output().upper()\n",
            "let imported = api.Stage(row, convert)\nimported.output().score()\n",
            "let local = Model(op: named, row: row)\nlocal.output().score()\n",
            "let tagged = api.Stage(op: |entry| Label(entry.label()), row: row)\n",
            "let next = tagged.map(|tag| Entry(str(tag.score())))\nnext.output().label()\n",
            "let packed = Model(row, |item| [(item, 1)])\n",
            "for (element, index) in packed.output() { element.label() }\n",
        )
    );
    let mut c = Client::with_capabilities(
        root.path(),
        json!({}),
        json!({
            "textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}
        }),
    );
    let uri = c.open(&root.path().join("main.u"), &source);
    for (marker, name) in [
        ("|x| x.§label", "label"),
        ("stage.input().§label", "label"),
        ("stage.output().§upper", "toUppercase"),
        ("imported.output().§score", "score"),
        ("local.output().§score", "score"),
        ("entry.§label", "label"),
        ("tag.§score", "score"),
        ("next.output().§label", "label"),
        ("element.§label", "label"),
    ] {
        includes(&mut c, &uri, &source, marker, name);
    }
    for (marker, label) in [
        ("|§x|", "x: Row"),
        ("let sta§ge", "Stage<Row, str>"),
        ("let im§ported", "Stage<Row, Tag>"),
        ("let lo§cal", "Stage<Row, Tag>"),
        ("let ta§gged", "Stage<Row, Tag>"),
        ("let ne§xt", "Stage<Row, Row>"),
    ] {
        let info = c.call("textDocument/hover", spot(&uri, &source, marker));
        assert!(
            info["contents"]["value"].as_str().unwrap().contains(label),
            "{marker}: {info}"
        );
    }
    let ty = c.call("textDocument/typeDefinition", spot(&uri, &source, "|§x|"));
    assert_eq!(ty[0]["uri"], file(&interface), "{ty}");
    let sig = c.call(
        "textDocument/signatureHelp",
        spot(&uri, &source, "stage.output(§)"),
    );
    assert_eq!(sig["signatures"][0]["label"], "fn output() -> str", "{sig}");
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    let partial = format!("{base}let model = Model(row, |record| record.la");
    c.change(&uri, &partial, 2);
    let choices = c.call(
        "textDocument/completion",
        spot(&uri, &partial, "record.la§"),
    );
    let label = choices["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "label");
    assert_eq!(label.unwrap()["insertText"], "label()$0", "{choices}");
    let partial = format!("{base}let model = Model(row, |record| record.label())\nmodel.output().");
    c.change(&uri, &partial, 3);
    includes(&mut c, &uri, &partial, "model.output().§", "toUppercase");
    c.finish();
}

#[test]
fn generic_source_constructors_infer_nested_input_and_callback_result() {
    let root = tempfile::tempdir().unwrap();
    let source = concat!(
        "class Tag { fn score() -> int: 1 }\n",
        "class Row { fn tag() -> Tag: Tag() }\n",
        "class Stage<T, R> {\n",
        "    fn init(rows: [T], op: fn(T) -> R) {}\n",
        "    fn value(fallback: R) -> R: fallback\n",
        "}\n",
        "class Project<R> {\n",
        "    fn init<T>(item: T, op: fn(T) -> R) {}\n",
        "    fn value(fallback: R) -> R: fallback\n",
        "}\n",
        "fn named(row: Row) -> Tag: row.tag()\n",
        "let inferred = Stage([Row()], |x| x.tag())\n",
        "let direct = Stage([Row()], named)\n",
        "let projected = Project(Row(), |item| item.tag())\n",
        "inferred.value(Tag()).score()\n",
        "direct.value(Tag()).score()\n",
        "projected.value(Tag()).score()\n",
    );
    let mut c = Client::start(root.path(), json!({}));
    let uri = c.open(&root.path().join("native.u"), source);
    includes(&mut c, &uri, source, "x.§tag", "tag");
    includes(&mut c, &uri, source, "item.§tag", "tag");
    let projected = c.call("textDocument/hover", spot(&uri, source, "let pro§jected"));
    assert!(
        projected["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Project<Tag>"),
        "{projected}"
    );
    for marker in ["let inf§erred", "let dir§ect"] {
        let hover = c.call("textDocument/hover", spot(&uri, source, marker));
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("Stage<Row, Tag>"),
            "{hover}"
        );
    }
    for marker in ["inferred.value(§Tag", "direct.value(§Tag"] {
        let help = c.call("textDocument/signatureHelp", spot(&uri, source, marker));
        assert_eq!(
            help["signatures"][0]["parameters"][0]["label"], "fallback: Tag",
            "{help}"
        );
    }
    assert!(c.diagnostics(&uri).is_empty(), "{:?}", c.diagnostics(&uri));
    c.finish();
}

#[test]
fn generic_python_constructors_keep_only_unambiguous_callback_results() {
    let source = concat!(
        "use pipeline as p\n",
        "let stage = p.Stage(p.Row(), |x| x.label())\n",
        "stage.output().upper()\n",
        "let direct = p.Stage(p.Row(), p.make)\n",
        "direct.output().score()\n",
        "let conflict = p.Duo(|a| p.Row(), |b| p.Tag())\n",
        "conflict.output().unknown()\n",
        "let ambiguous = p.Choice(|either| p.Tag())\n",
        "ambiguous.output().unknown()\n",
        "let values: any = [p.Row()]\n",
        "let spread = p.Stage(...values, op: |maybe| p.Tag())\n",
        "spread.output().unknown()\n",
        "let mismatch = p.Stage(p.Row(), |x, y| p.Tag())\n",
        "mismatch.output().unknown()\n",
    );
    for suffix in ["py", "pyi"] {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join(format!("pipeline.{suffix}")),
            r#"from typing import Callable, overload
class Row:
    def label(self) -> str: ...
class Tag:
    def score(self) -> int: ...
class Stage[T, R]:
    def __init__(self, row: T, op: Callable[[T], R]) -> None: ...
    def output(self) -> R: ...
class Duo[R]:
    def __init__(self, first: Callable[[Row], R], second: Callable[[Row], R]) -> None: ...
    def output(self) -> R: ...
class Choice[R]:
    @overload
    def __init__(self, op: Callable[[Row], R]) -> None: ...
    @overload
    def __init__(self, op: Callable[[Tag], R]) -> None: ...
    def __init__(self, op): ...
    def output(self) -> R: ...
def make(row: Row) -> Tag: ...
"#,
        )
        .unwrap();
        let mut c = Client::start(root.path(), json!({"workspaceTrusted":true}));
        let uri = c.open(&root.path().join("host.u"), source);
        assert_eq!(c.inspect("pipeline")["errors"], json!([]));
        includes(&mut c, &uri, source, "x.§label", "label");
        includes(&mut c, &uri, source, "stage.output().§upper", "toUppercase");
        includes(&mut c, &uri, source, "direct.output().§score", "score");
        for marker in [
            "conflict.output().§unknown",
            "ambiguous.output().§unknown",
            "spread.output().§unknown",
            "mismatch.output().§unknown",
        ] {
            let choices = c.call("textDocument/completion", spot(&uri, source, marker));
            let names = labels(&choices);
            assert!(
                !names.contains(&"label") && !names.contains(&"score"),
                "{suffix}: {marker} {names:?}"
            );
        }
        c.finish();
    }
}
