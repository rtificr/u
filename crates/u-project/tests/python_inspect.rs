use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};
use tempfile::tempdir;
use u_project::python_inspect::{Key, interface, static_interface};

fn key(directory: &Path, module: &str) -> Key {
    Key {
        directory: directory.to_owned(),
        interpreter: u_project::python_interpreter(directory),
        module: module.to_owned(),
    }
}

fn checked(key: &Key) -> String {
    let text = interface(key, Duration::from_secs(30), &AtomicBool::new(false)).unwrap();
    let parsed = u_syntax::parse_interface("generated.ui", &text).unwrap();
    assert_eq!(parsed.module.join("."), key.module);
    u_types::check_interface(&parsed, "generated.ui", &text).unwrap();
    text
}

fn check_import(module: &str, text: &str, program: &str) -> u_project::Analysis {
    let dir = tempdir().unwrap();
    let ui = dir
        .path()
        .join(module.split('.').collect::<PathBuf>())
        .with_extension("ui");
    fs::create_dir_all(ui.parent().unwrap()).unwrap();
    fs::write(&ui, text).unwrap();
    let main = dir.path().join("main.u");
    fs::write(&main, format!("use {module} as api\n{program}\n")).unwrap();
    let result = u_project::analyze(&main, &Default::default()).unwrap();
    assert!(
        result
            .interfaces
            .values()
            .any(|p| p == &ui.canonicalize().unwrap())
    );
    result
}

fn accepts(module: &str, text: &str, program: &str) {
    let result = check_import(module, text, program);
    assert!(
        result.problems.is_empty(),
        "{module} | {program}: {:?}",
        result.problems
    );
}

#[test]
fn generates_stable_typed_host_signatures_and_safe_fields() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("local")).unwrap();
    fs::write(dir.path().join("local/__init__.py"), "").unwrap();
    fs::write(
        dir.path().join("local/model.py"),
        r#"
from __future__ import annotations
import os
os.write(1, b"native startup logging\n")
print("ordinary logging")

class Base:
    enabled: bool = True
    def inherited(self, *args: str, verbose: bool = True, **rest: int) -> None:
        ...

class Item(Base):
    quantity: int
    def __init__(self, amount: int = 3):
        ...
    @property
    def price(self) -> float:
        raise AssertionError("never evaluate properties")
    @classmethod
    def parse(cls, text: str) -> Item:
        ...
    @staticmethod
    def static(self: str, /) -> bool:
        ...
    def value(this, extra: dict[str, list[int]]) -> int:
        ...

def make(x: int, /, y: str = "a-private-value", *, flag: bool, note = None) -> Item:
    ...
def dynamic(a: Unknown, *items, **rest):
    ...
def placeholder(x: "bad) -> int\nfn malicious("):
    ...
def take(x: Item) -> list[Item]:
    ...
class Array:
    ...
def match(x):
    ...
def with_reserved(match: str) -> float:
    ...
answer = 42
_hidden = True
"#,
    )
    .unwrap();
    let key = key(dir.path(), "local.model");
    let text = checked(&key);
    for expected in [
        "fn make(x: int, /, y: str = ..., *, flag: bool, note: any = ...) -> Item",
        "fn dynamic(a: any, *items: any, **rest: any) -> any",
        "fn placeholder(x: any) -> any",
        "fn take(x: Item) -> Array<Item>",
        "class Item {\n    fn init(amount: int = ...) -> ()",
        "let enabled: bool",
        "let quantity: int",
        "const price: float",
        "fn inherited(*args: str, verbose: bool = ..., **rest: int) -> ()",
        "fn parse(text: str) -> Item",
        "fn static(self: str, /) -> bool",
        "fn value(extra: Dict<str, Array<int>>) -> int",
        "fn Array(",
        "fn with_reserved(*args: any, **kwargs: any) -> float",
        "let answer: int",
    ] {
        assert!(text.contains(expected), "missing {expected} in\n{text}");
    }
    for hidden in [
        "logging",
        "private-value",
        "fn match(",
        "_hidden",
        "malicious",
    ] {
        assert!(!text.contains(hidden), "{text}");
    }
    assert_eq!(text, checked(&key));
    accepts(
        &key.module,
        &text,
        r#"
let product = api.make(1, flag: true)
let price: float = product.price
product.inherited("one", "two", verbose: false, n: 3)
let another = api.Item(amount: 1)
let values: Array<Item> = api.take(another)
"#,
    );
    for invalid in [
        "api.make(x: 1, flag: true)",
        "api.make(1)",
        "api.make(1, flag: 2)",
        "api.Item(amount: false)",
        "api.Item().inherited(1)",
    ] {
        let result = check_import(&key.module, &text, invalid);
        assert!(!result.problems.is_empty(), "{invalid}");
    }
}

#[test]
fn dataclasses_share_typed_constructor_order_and_readonly_fields_without_calling_factories() {
    let dir = tempdir().unwrap();
    let package = dir.path().join("records");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from __future__ import annotations
import dataclasses as dc
from dataclasses import dataclass as record, field as col, InitVar as Input
from typing import ClassVar as Shared, Callable

def make_tags():
    open("factory-called", "w").close()
    return []

def square(x: int) -> int:
    return x * x

@record(frozen=True)
class Transform:
    op: Callable[[int], int] = col(default=square)

@record(frozen=True)
class Base:
    uid: int
    label: str = "anon"
    schema: Shared[int] = 1
    sizes: list[int] = col(default_factory=list, kw_only=True)

@dc.dataclass(frozen=True, slots=True)
class Row(Base):
    uid: float
    tags: list[str] = col(default_factory=make_tags)
    amount: float = dc.field(kw_only=True)
    token: Input[str] = "private"
    computed: int = col(init=False, default=42)
    boundary: dc.KW_ONLY
    key: int = col(default=7, kw_only=False)
    name: str = "n"

@record
class Mutable:
    version = 1
    score: int

@dc.dataclass(kw_only=True)
class Batch[T]:
    rows: list[T] = col(kw_only=False)
    limit: int
    reverse: bool = False
"#,
    )
    .unwrap();
    for data in [
        declarations(dir.path(), "records"),
        metadata(dir.path(), "records"),
    ] {
        let row = item(&data["items"], "Row");
        assert_eq!(row["signature_known"], true, "{row}");
        let params = row["parameters"].as_array().unwrap();
        assert_eq!(
            params
                .iter()
                .map(|p| p["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "uid", "label", "tags", "token", "key", "sizes", "amount", "name"
            ]
        );
        for (index, param) in params.iter().enumerate() {
            assert_eq!(
                param["optional"] == true,
                !matches!(index, 0 | 6),
                "{param}"
            );
            assert_eq!(param["kind"] == "KEYWORD_ONLY", index >= 5, "{param}");
        }
        assert_eq!(params[3]["annotation"], "str");
        let fields = &row["members"];
        for name in ["uid", "label", "sizes", "amount", "tags", "computed"] {
            assert_eq!(item(fields, name)["readonly"], true, "{fields}");
        }
        assert!(
            !fields
                .as_array()
                .unwrap()
                .iter()
                .any(|member| { matches!(member["name"].as_str(), Some("token" | "boundary")) })
        );
        assert_ne!(
            item(&item(&data["items"], "Mutable")["members"], "score")["readonly"],
            true
        );
    }
    let job = key(dir.path(), "records");
    let stub = static_interface(&job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap();
    for text in [stub, checked(&job)] {
        for expected in [
            "fn init(uid: float, label: str = ..., tags: Array<str> = ..., token: str = ..., key: int = ..., *, sizes: Array<int> = ..., amount: float, name: str = ...) -> ()",
            "const uid: float",
            "const computed: int",
            "const tags: Array<str>",
            "const op: fn(int) -> int",
            "let score: int",
            "class Batch<T> {",
            "fn init(rows: Array<T>, *, limit: int, reverse: bool = ...) -> ()",
        ] {
            assert!(text.contains(expected), "missing {expected} in\n{text}");
        }
        assert!(!text.contains("private"));
        accepts(
            "records",
            &text,
            r#"
let row = api.Row(1, token: "test", amount: 2.5)
let batch = api.Batch([row], limit: 3)
let name: str = batch.rows[0].label
let score: int = api.Transform().op(3)
let entry = api.Mutable(7)
entry.score = 4
"#,
        );
        for invalid in [
            "api.Row(1)",
            "api.Row(1, amount: 3, computed: 4)",
            "api.Row(1, amount: 3, schema: 2)",
            "api.Row(1, amount: 3, token: false)",
            "api.Batch([1], 3)",
            "api.Transform().op()",
            "let row = api.Row(1, amount: 3)\nrow.uid = 2.0",
        ] {
            assert!(
                !check_import("records", &text, invalid).problems.is_empty(),
                "{invalid}"
            );
        }
    }
    assert!(!dir.path().join("factory-called").exists());
}

#[test]
fn static_dataclass_constructor_requires_proven_decorators_bases_and_options() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("schema.pyi"),
        r#"import dataclasses as dc
from dataclasses import dataclass as record, field
from unavailable import dataclass as other

@record()
class Base:
    scale: int = -1
@record
class Child(Base):
    scale: float
@record(slots=True)
class Slotted:
    scale: int = 1
@record
class Required(Slotted):
    scale: float
@record
class Explicit:
    label: str
    def __init__(self, code: int, /) -> None: ...
@record(init=False, frozen=True)
class Manual:
    label: str
@other(frozen=True)
class External:
    label: str
@wrap
@record(frozen=True)
class Wrapped:
    label: str
@dc.dataclass(frozen=unknown())
class Dynamic:
    label: str
@record(frozen=True)
class UnknownBase(missing.Base):
    label: str
@record(frozen=True)
class Conditional:
    label: str
if flag:
    Conditional = other
@record(frozen=True)
class AmbiguousBase(Conditional):
    label: str
@record(frozen=True)
class UnknownField:
    label: str = field(kw_only=FLAG)
@record(frozen=True)
class Shadowed:
    field = another
    label: str = field()
class Properties:
    @custom.property
    def dynamic(self) -> int: ...
    @wrap
    @property
    def wrapped(self) -> int: ...
    @property
    def fixed(self) -> int: ...
"#,
    )
    .unwrap();
    let data = declarations(dir.path(), "schema");
    let items = &data["items"];
    for name in [
        "External",
        "Wrapped",
        "Dynamic",
        "UnknownBase",
        "Conditional",
        "AmbiguousBase",
        "UnknownField",
        "Shadowed",
    ] {
        let class = item(items, name);
        assert!(class["signature"].is_null(), "{class}");
        assert_ne!(
            item(&class["members"], "label")["readonly"],
            true,
            "{class}"
        );
    }
    let manual = item(items, "Manual");
    assert!(manual["signature"].is_null());
    assert_eq!(item(&manual["members"], "label")["readonly"], true);
    let text = static_interface(
        &key(dir.path(), "schema"),
        Duration::from_secs(10),
        &AtomicBool::new(false),
    )
    .unwrap();
    for expected in [
        "class Child {\n    fn init(scale: float = ...) -> ()",
        "class Required {\n    fn init(scale: float) -> ()",
        "class Explicit {\n    fn init(code: int, /) -> ()",
        "class Manual {\n    fn init(*args: any, **kwargs: any) -> ()",
        "let dynamic: int",
        "let wrapped: int",
        "const fixed: int",
    ] {
        assert!(text.contains(expected), "missing {expected} in\n{text}");
    }
    // A local dataclasses module can replace the standard decorator. Static
    // inspection must not import it or rely on its spelling.
    fs::write(
        dir.path().join("dataclasses.py"),
        "open('imported', 'w').close()\n",
    )
    .unwrap();
    let shadowed = declarations(dir.path(), "schema");
    for name in ["Base", "Manual"] {
        let class = item(&shadowed["items"], name);
        assert!(class["signature"].is_null(), "{class}");
        assert!(
            class["members"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m["readonly"] != true)
        );
    }
    assert!(!dir.path().join("imported").exists());
}

#[test]
fn generated_interfaces_preserve_generics_callbacks_and_fixed_tuple_shapes() {
    let dir = tempdir().unwrap();
    let job = key(dir.path(), "batches");
    let source = r#"
from typing import Annotated, Callable, Generic, Self, TypeVar
from typing import Dict as Table, List as Rows, Tuple as Pair
import collections.abc as abc
T = TypeVar("T")
R = TypeVar("R")

class Row:
    def label(self) -> str: ...
class Batch(Generic[T]):
    rows: list[T]
    def __init__(self, rows: list[T]): self.rows = rows
    def get(self, i: int) -> T: ...
    def clone(self) -> Self: ...
    def apply(self, f: Callable[[T], R]) -> list[R]: ...
def load(rows: list[Row]) -> Batch[Row]: ...
def transform[T, R](rows: list[T], f: Callable[[T], R]) -> list[R]: ...
def compose(f: abc.Callable[[Callable[[Row], str], int], tuple[Row, int]]) -> Callable[[], Row]: ...
def dims(x: Annotated[int, "pixels, ]", {"k": [1, 2]}]) -> tuple[int]: ...
def groups() -> dict[str, list[tuple[Row, float]]]: ...
def scores(rows: Rows[Row]) -> Table[str, Pair[Row, float]]: ...
def sample(x: tuple[int, tuple[str, float]]) -> tuple[Row, int]: ...
"#;
    for prefix in ["", "from __future__ import annotations\n"] {
        fs::write(dir.path().join("batches.py"), format!("{prefix}{source}")).unwrap();
        let stub =
            static_interface(&job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap();
        for text in [stub, checked(&job)] {
            for expected in [
                "class Batch<T> {",
                "fn init(rows: Array<T>) -> ()",
                "let rows: Array<T>",
                "fn get(i: int) -> T",
                "fn clone() -> Batch<T>",
                "fn apply<R>(f: fn(T) -> R) -> Array<R>",
                "fn load(rows: Array<Row>) -> Batch<Row>",
                "fn transform<T, R>(rows: Array<T>, f: fn(T) -> R) -> Array<R>",
                "fn compose(f: fn(fn(Row) -> str, int) -> (Row, int)) -> fn() -> Row",
                "fn dims(x: int) -> (int,)",
                "fn groups() -> Dict<str, Array<(Row, float)>>",
                "fn scores(rows: Array<Row>) -> Dict<str, (Row, float)>",
                "fn sample(x: (int, (str, float))) -> (Row, int)",
            ] {
                assert!(text.contains(expected), "missing {expected} in\n{text}");
            }
            assert!(!text.contains("pixels"), "{text}");
            accepts(
                "batches",
                &text,
                r#"
let row = api.Row()
let labels: Array<str> = api.load([row]).clone().apply(|x| x.label())
let mapped: Array<str> = api.transform([row], |x| x.label())
let selected: str = api.groups()["A"][0][0].label()
let width: int = api.dims(4)[0]
"#,
            );
            for invalid in [
                "api.load([api.Row()]).get(0).unknown()",
                "api.transform([api.Row()], |x| x.unknown())",
                "api.sample((1, (true, 3.0)))",
                "api.dims(false)",
            ] {
                assert!(
                    !check_import("batches", &text, invalid).problems.is_empty(),
                    "{invalid}"
                );
            }
        }
    }
}

#[test]
fn generated_interfaces_widen_unrepresentable_shapes_without_evaluating_bounds() {
    let dir = tempdir().unwrap();
    let source = r#"
from __future__ import annotations
from typing import Callable, TypeVar, TypeVarTuple, Generic, Self
def side_effect():
    open("executed", "w").close()
    return str
S = TypeVar("S", int, str)
T = TypeVar("T")
Ts = TypeVarTuple("Ts")
class Collection[T]:
    def convert[T](self, value: T) -> T: ...
    def replace[Collection](self, value: Collection) -> Self: ...
class Shadow[Shadow]:
    def clone(self) -> Self: ...
class Mixed(Generic[T, *Ts]): ...
class Pack[*Ts]: ...
def bound[T: side_effect()](x: T) -> T: ...
def constrained(x: S) -> S: ...
def variadic[**P](f: Callable[P, str]) -> str: ...
def optional(x: int | None) -> str | int: ...
def open_callback(f: Callable[..., int]) -> Callable[..., str]: ...
def variable() -> tuple[int, ...]: ...
def empty() -> tuple[()]: ...
def external() -> missing.Row: ...
def wrong() -> Collection[int, int]: ...
def quoted() -> "tuple[str, )]": ...
def uncertain() -> "Annotated[str, 'truncated]": ...
"#;
    fs::write(dir.path().join("unclear.py"), source).unwrap();
    let job = key(dir.path(), "unclear");
    let stub = static_interface(&job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap();
    for text in [stub, checked(&job)] {
        for expected in [
            "fn convert(value: any) -> any",
            "fn replace<Collection>(value: Collection) -> any",
            "fn clone() -> any",
            "class Mixed {",
            "class Pack {",
            "fn bound(x: any) -> any",
            "fn constrained(x: any) -> any",
            "fn variadic(f: any) -> str",
            "fn optional(x: any) -> any",
            "fn open_callback(f: any) -> any",
            "fn variable() -> any",
            "fn empty() -> any",
            "fn external() -> any",
            "fn wrong() -> any",
            "fn quoted() -> any",
            "fn uncertain() -> any",
        ] {
            assert!(text.contains(expected), "missing {expected} in\n{text}");
        }
    }
    assert!(!dir.path().join("executed").exists());
}

#[test]
fn adjacent_stub_bounds_do_not_become_unconstrained_class_parameters() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("shapes.py"),
        "class Matrix: ...\nclass Batch: ...\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("shapes.pyi"),
        r#"from typing import Generic, TypeVar
_Shape = TypeVar("_Shape", bound=tuple[int, ...], default=tuple[int, ...])
T = TypeVar("T")
class Matrix(Generic[_Shape]): ...
class Batch(Generic[T]): ...
"#,
    )
    .unwrap();
    let job = key(dir.path(), "shapes");
    let stub = static_interface(&job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap();
    for text in [stub, checked(&job)] {
        assert!(text.contains("class Matrix {"), "{text}");
        assert!(text.contains("class Batch<T> {"), "{text}");
        accepts("shapes", &text, "let m: api.Matrix = api.Matrix()");
    }
}

#[test]
fn static_interfaces_preserve_shared_signatures_and_widen_ambiguous_overloads() {
    let dir = tempdir().unwrap();
    let pkg = dir.path().join("paint-stubs");
    fs::create_dir(&pkg).unwrap();
    fs::write(
        pkg.join("__init__.pyi"),
        r#"
from .parts import Style as Style
from .parts import Internal
from typing import overload, TypeAlias

Counts: TypeAlias = list[int]
def rows(values: Counts) -> Counts: ...
def hidden() -> Internal: ...
async def fetch() -> Style: ...
@overload
def parse(value: int) -> int: ...
@overload
def parse(value: str) -> str: ...
@overload
def combine(n: int) -> int: ...
@overload
def combine(data: str, size: int) -> int: ...
"#,
    )
    .unwrap();
    fs::write(
        pkg.join("parts.pyi"),
        r#"
from typing import overload, Self

class Internal: ...
class Style:
    class Detail: ...
    @overload
    def __init__(self, value: int) -> None: ...
    @overload
    def __init__(self, name: str, *, clamp: bool) -> None: ...
    @property
    def active(self) -> bool: ...
    @classmethod
    def make(cls, n: int, /) -> Self: ...
    @staticmethod
    def clean(text: str, /) -> str: ...
    @overload
    def apply(self, item: int, /, *, label: str) -> str: ...
    @overload
    def apply(self, item: str, /, *, label: str = ...) -> str: ...
"#,
    )
    .unwrap();
    let job = key(dir.path(), "paint");
    let text = static_interface(&job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap();
    for expected in [
        "fn rows(values: Array<int>) -> Array<int>",
        "fn hidden() -> any",
        "fn fetch() -> any",
        "fn parse(value: any) -> any",
        "fn combine(*args: any, **kwargs: any) -> int",
        "class Style {\n    fn init(*args: any, **kwargs: any) -> ()",
        "const Detail: any",
        "const active: bool",
        "fn make(n: int, /) -> Style",
        "fn clean(text: str, /) -> str",
        "fn apply(item: any, /, *, label: str = ...) -> str",
    ] {
        assert!(text.contains(expected), "missing {expected} in\n{text}");
    }
    assert!(!text.contains("Internal"), "{text}");
    accepts(
        "paint",
        &text,
        r#"
let first = api.Style(3)
let second = api.Style("ink", clamp: true)
let enabled: bool = second.active
let label: str = first.apply(1, label: "abc")
let title: str = second.apply("ink")
let total: int = api.combine("abc", 3)
let lengths: Array<int> = api.rows([1, 2])
api.parse("x")
api.parse(42)
"#,
    );
    for invalid in [
        "api.Style(1).apply(item: 2)",
        "api.Style(1).apply(2, label: 1)",
        "api.Style(1).clean(3)",
    ] {
        assert!(
            !check_import("paint", &text, invalid).problems.is_empty(),
            "{invalid}"
        );
    }
}

#[test]
fn static_interfaces_share_name_checks_cancellation_and_worker_limits() {
    let dir = tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let timeout = Duration::from_secs(10);
    let err = static_interface(&key(dir.path(), "../outside"), timeout, &cancel).unwrap_err();
    assert!(err.contains("Unsupported Python module name"), "{err}");
    let job = key(dir.path(), "limits");
    let file = dir.path().join("limits.pyi");
    fs::write(
        &file,
        "@overload\ndef pick(x: int) -> int: ...\n".repeat(13),
    )
    .unwrap();
    let err = static_interface(&job, timeout, &AtomicBool::new(true)).unwrap_err();
    assert!(err.contains("cancelled"), "{err}");
    let err = static_interface(&job, Duration::ZERO, &cancel).unwrap_err();
    assert!(err.contains("timed out"), "{err}");
    let err = static_interface(&job, timeout, &cancel).unwrap_err();
    assert!(err.contains("truncated"), "{err}");
    fs::File::create(&file).unwrap().set_len(2_000_001).unwrap();
    let err = static_interface(&job, timeout, &cancel).unwrap_err();
    assert!(err.contains("source budget"), "{err}");
}

#[test]
fn tuple_docstrings_are_unambiguous_editor_hints_only() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("provider.py"), "class Row: ...\n").unwrap();
    let package = dir.path().join("stats");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from provider import Row as External
class Row: ...
class Score: ...
def summary(x: int):
    """summary(x: int) -> (Row, Score)"""
def aliased():
    """aliased() -> (External, Score)"""
def nested():
    """nested() -> tuple[list[Row], Score]"""
def scalar(x: int) -> int:
    """scalar(x: int) -> (Row, Score)"""
def mixed(x):
    """mixed(x) -> (Row, Score)

    mixed(x, y) -> Row
    """
def alternative():
    """alternative() -> (Row, Score) or Row"""
def invalid():
    """invalid() -> (open('executed', 'w'), Score)"""
def unrelated():
    """someone_else() -> (Row, Score)"""
class _Native:
    __signature__ = object()
    def __call__(self, *args): ...
native = _Native()
native.__doc__ = "native(x, dim=None, *, keep=False) -> (Row, Score)"
variable = _Native()
variable.__doc__ = "variable(x) -> Tuple[Row, ...]"
"#,
    )
    .unwrap();
    let live = metadata(dir.path(), "stats");
    for data in [&live, &declarations(dir.path(), "stats")] {
        let items = &data["items"];
        let summary = item(items, "summary");
        assert_eq!(summary["returns"], "tuple[Row, Score]", "{summary}");
        assert_eq!(summary["return_hint_only"], true);
        assert_eq!(
            item(items, "aliased")["returns"],
            "tuple[provider.Row, Score]"
        );
        assert_eq!(item(items, "nested")["returns"], "tuple[list[Row], Score]");
        assert_eq!(item(items, "scalar")["returns"], "int");
        assert_ne!(item(items, "scalar")["return_hint_only"], true);
        for name in ["mixed", "alternative", "invalid", "unrelated"] {
            let call = item(items, name);
            assert!(call["returns"].is_null(), "{call}");
        }
    }
    let native = item(&live["items"], "native");
    assert_eq!(native["returns"], "tuple[Row, Score]");
    assert_eq!(native["parameters"][2]["kind"], "KEYWORD_ONLY");
    assert_eq!(native["return_hint_only"], true);
    assert_ne!(native["signature_known"], true);
    assert_eq!(
        item(&live["items"], "variable")["returns"],
        "Tuple[Row, ...]"
    );
    let job = key(dir.path(), "stats");
    let stub = static_interface(&job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap();
    for text in [stub, checked(&job)] {
        assert!(text.contains("fn summary(x: int) -> any"), "{text}");
        assert!(text.contains("fn scalar(x: int) -> int"), "{text}");
        assert!(!text.contains("-> (Row, Score)"), "{text}");
    }
    assert!(!dir.path().join("executed").exists());
}

#[test]
fn tuple_subclasses_require_fixed_declared_slots_and_unmodified_protocols() {
    let dir = tempdir().unwrap();
    let package = dir.path().join("pairs");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from typing import Tuple as Fixed
class Row: ...
class Score: ...
class Pair(tuple[Row, Score]):
    def first(self) -> Row: ...
class Single(Fixed[Row]): ...
class Variable(tuple[Row, ...]): ...
class Empty(tuple[()]): ...
class Reordered(tuple[Row, Score]):
    def __iter__(self): ...
class Projected(tuple[Row, Score]):
    def __getitem__(self, i: int) -> Row: ...
def read() -> Pair: ...
"#,
    )
    .unwrap();
    for data in [
        declarations(dir.path(), "pairs"),
        metadata(dir.path(), "pairs"),
    ] {
        let items = &data["items"];
        assert_eq!(item(items, "Pair")["tuple_base"], "tuple[Row, Score]");
        assert_eq!(item(items, "Single")["tuple_base"], "tuple[Row]");
        assert!(matches!(
            item(items, "read")["returns"].as_str(),
            Some("Pair" | "pairs.Pair")
        ));
        for name in ["Variable", "Empty", "Reordered", "Projected"] {
            let class = item(items, name);
            assert!(class["tuple_base"].is_null(), "{class}");
        }
    }
    let job = key(dir.path(), "pairs");
    let stub = static_interface(&job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap();
    for text in [stub, checked(&job)] {
        assert!(text.contains("fn read() -> Pair"), "{text}");
        accepts("pairs", &text, "let x: Row = api.read().first()");
    }
    fs::write(
        dir.path().join("shadow.pyi"),
        "class tuple[T, R]: ...\nclass Pair(tuple[int, str]): ...\n",
    )
    .unwrap();
    let shadow = declarations(dir.path(), "shadow");
    assert!(item(&shadow["items"], "Pair")["tuple_base"].is_null());
}

#[test]
fn tuple_sidecars_follow_only_loaded_classes_and_preserve_overload_selection() {
    let dir = tempdir().unwrap();
    // The inspector reports paths relative to the physical working directory.
    let package = dir.path().canonicalize().unwrap().join("dataset");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from typing import overload
from . import results
class Row: ...
class Table:
    def best(self) -> "dataset.results.Pair":
        """best() -> (Row, Row)"""
    @overload
    def select(self) -> Row: ...
    @overload
    def select(self, n: int) -> "dataset.results.Pair": ...
    def select(self, *args):
        """select(n=None) -> (Row, Row)"""
def missing() -> "dataset.unloaded.Pair": ...
def fake() -> "dataset.results.Fake": ...
def changed() -> "dataset.results.Changed": ...
def lazy() -> "dataset.results.Dynamic": ...
"#,
    )
    .unwrap();
    fs::write(
        package.join("results.py"),
        r#"class Pair(tuple): ...
class Fake: ...
class Changed(tuple):
    def __iter__(self): ...
def __getattr__(name):
    if name == "Dynamic":
        open("hook", "w").close()
    raise AttributeError(name)
"#,
    )
    .unwrap();
    let sidecar = package.join("results.pyi");
    fs::write(
        &sidecar,
        r#"from dataset import Row as R
open("stub", "w").close()
class Pair(tuple[R, int]): ...
class Changed(tuple[R, int]): ...
class Fake(tuple[R, int]): ...
"#,
    )
    .unwrap();
    fs::write(
        package.join("unloaded.py"),
        "open('imported', 'w').close()\n",
    )
    .unwrap();
    let job = key(dir.path(), "dataset");
    let overlay = u_project::python_inspect::inspect_editor(
        &job,
        Duration::from_secs(10),
        &AtomicBool::new(false),
        true,
    )
    .unwrap();
    for data in [metadata(dir.path(), "dataset"), overlay] {
        let items = &data["items"];
        let members = &item(items, "Table")["members"];
        let best = item(members, "best");
        assert_eq!(best["returns"], "dataset.results.Pair");
        assert_eq!(best["tuple_hint"], "tuple[dataset.Row, int]", "{best}");
        let select = item(members, "select");
        assert!(select["tuple_hint"].is_null(), "{select}");
        assert!(select["overloads"][0]["tuple_hint"].is_null());
        assert_eq!(
            select["overloads"][1]["tuple_hint"], "tuple[dataset.Row, int]",
            "{select}"
        );
        for name in ["missing", "fake", "changed", "lazy"] {
            assert!(item(items, name)["tuple_hint"].is_null(), "{name}");
        }
        assert!(
            data["dependencies"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p.as_str() == sidecar.to_str())
        );
    }
    for marker in ["hook", "stub", "imported"] {
        assert!(!dir.path().join(marker).exists(), "{marker}");
    }
}

#[test]
fn native_docstrings_and_unknown_callables() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("native_example.py"),
        r#"
class _Callable:
    __signature__ = object()
    def __call__(self):
        ...
convert = _Callable()
convert.__doc__ = "convert(x: int, /, *args, dtype=None, **kwargs) -> float"
other = _Callable()
other.__doc__ = "An opaque callable"
def zero() -> None:
    ...
"#,
    )
    .unwrap();
    let text = checked(&key(dir.path(), "native_example"));
    assert!(
        text.contains(
            "fn convert(x: int, /, *args: any, dtype: any = ..., **kwargs: any) -> float"
        ),
        "{text}"
    );
    assert!(
        text.contains("fn other(*args: any, **kwargs: any) -> any"),
        "{text}"
    );
    assert!(text.contains("fn zero() -> ()"), "{text}");
}

#[test]
fn standard_library_modules_and_module_aliases_check() {
    let dir = tempdir().unwrap();
    let math = checked(&key(dir.path(), "math"));
    assert!(math.contains("let pi: float"));
    assert!(math.contains("fn sqrt("));
    assert!(checked(&key(dir.path(), "os.path")).contains("fn join("));
    assert!(checked(&key(dir.path(), "pathlib")).contains("class Path {"));
    let err = interface(
        &key(dir.path(), "math.sqrt"),
        Duration::from_secs(10),
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(err.contains("attribute"), "{err}");
}

#[test]
fn prose_returns_sections_are_not_static_type_contracts() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("estimate.py"),
        r#"
def measure(x):
    """Return a result and an uncertainty.

    Returns
    -------
    value : float
        The result.
    error : float
        An error estimate.
    """
    return x, 0.1

def union(x) -> "float | tuple[float, float]":
    return x
"#,
    )
    .unwrap();
    let job = key(dir.path(), "estimate");
    let text = checked(&job);
    assert!(text.contains("fn measure(x: any) -> any"), "{text}");
    assert!(text.contains("fn union(x: any) -> any"), "{text}");
    accepts(
        "estimate",
        &text,
        "let area = api.measure(2.0)\nprint(area[0])",
    );
    let data =
        u_project::python_inspect::inspect(&job, Duration::from_secs(10), &AtomicBool::new(false))
            .unwrap();
    assert_eq!(data["items"][0]["returns"], "float");
}

#[test]
fn rejects_invalid_paths_cancellation_timeout_and_truncation() {
    let dir = tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    for bad in [
        "",
        "a..b",
        "bad-name",
        "a.match",
        "one\nfn mock()",
        "a;pass",
    ] {
        let err = interface(&key(dir.path(), bad), Duration::from_secs(10), &cancel).unwrap_err();
        assert!(err.contains("Unsupported Python module name"), "{err}");
    }
    fs::write(dir.path().join("slow.py"), "import time\ntime.sleep(30)").unwrap();
    let err = interface(&key(dir.path(), "slow"), Duration::from_millis(80), &cancel).unwrap_err();
    assert!(err.contains("timed out"), "{err}");
    let err = interface(
        &key(dir.path(), "slow"),
        Duration::from_secs(10),
        &AtomicBool::new(true),
    )
    .unwrap_err();
    assert!(err.contains("cancelled"), "{err}");
    fs::write(
        dir.path().join("huge.py"),
        "globals().update({f'name{i}': i for i in range(8300)})",
    )
    .unwrap();
    let err = interface(&key(dir.path(), "huge"), Duration::from_secs(10), &cancel).unwrap_err();
    assert!(err.contains("truncated"), "{err}");
}

#[test]
#[ignore = "requires installed packages in a trusted ULANG_PYTHON_TEST_ENV or project .venv"]
fn installed_package_interfaces() {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    for (module, symbols, program) in [
        (
            "numpy",
            ["fn array(", "class ndarray {"],
            "let x = api.array([1, 2], dtype: api.float64)\nx.sum()",
        ),
        (
            "torch",
            ["fn tensor(", "class Tensor {"],
            "let x = api.tensor([1.0], dtype: api.float32)\nx.sum()",
        ),
        (
            "torch.nn",
            ["class Linear {", "fn forward("],
            "let layer = api.Linear(2, 3, bias: true)\nlayer.weight\nlayer(layer.weight)",
        ),
    ] {
        let mut job = key(&directory, module);
        if let Some(env) = std::env::var_os("ULANG_PYTHON_TEST_ENV") {
            job.interpreter = u_project::environment_interpreter(Path::new(&env));
        }
        let text = checked(&job);
        for symbol in symbols {
            assert!(text.contains(symbol), "missing {symbol} in {module}");
        }
        accepts(module, &text, program);
        eprintln!(
            "Checked generated {module}.ui with {} lines",
            text.lines().count()
        );
    }
}

fn metadata(directory: &Path, module: &str) -> serde_json::Value {
    u_project::python_inspect::inspect(
        &key(directory, module),
        Duration::from_secs(10),
        &AtomicBool::new(false),
    )
    .unwrap()
}

fn item<'a>(items: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    items
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("Missing {name}"))
}

fn declarations(directory: &Path, module: &str) -> serde_json::Value {
    let data = u_project::python_inspect::inspect_editor(
        &key(directory, module),
        Duration::from_secs(10),
        &AtomicBool::new(false),
        false,
    )
    .unwrap();
    assert_eq!(data["declarations"], true);
    data
}

#[test]
fn static_aliases_resolve_in_the_defining_scope_without_importing_dependencies() {
    let dir = tempdir().unwrap();
    let adapter = dir.path().join("adapter");
    fs::create_dir(&adapter).unwrap();
    let trap = "open('executed', 'w').close()\nraise AssertionError()\n";
    fs::write(dir.path().join("engine.py"), trap).unwrap();
    fs::write(adapter.join("__init__.py"), trap).unwrap();
    fs::write(
        adapter.join("__init__.pyi"),
        r#"
import engine as t
import engine.nn as layers
from engine import Tensor as T, Device
from typing import Callable, Literal, Annotated, overload
from .other import Batch as Batch, Network as Network

class Tensor: ...
class Model:
    param: layers.Parameter
    def __init__(self, input: T):
        self.input = input
    @property
    def layer(self) -> layers.Module: ...
    def next(self, name: Literal["t.Tensor"]) -> "list[t.Tensor]": ...
    def map(self, fn: Callable[[T, Device], T]) -> Annotated[T, "t.Tensor"]: ...

def make(value: t.Tensor) -> t.Tensor: ...
def batches() -> Batch[T]: ...
def empty() -> tuple[()]: ...
def arbitrary() -> t.factory(): ...
@overload
def convert(value: int) -> T: ...
@overload
def convert(value: str) -> Device: ...
"#,
    )
    .unwrap();
    fs::write(
        adapter.join("other.pyi"),
        "import remote as t\ntype Batch[X] = tuple[t.Row, X]\nclass Network:\n    def run(self) -> t.Tensor: ...\n",
    )
    .unwrap();
    let result = declarations(dir.path(), "adapter");
    let items = &result["items"];
    let make = item(items, "make");
    assert_eq!(make["signature"], "(value: t.Tensor) -> t.Tensor");
    assert_eq!(make["parameters"][0]["label"], "value: t.Tensor");
    assert_eq!(make["parameters"][0]["annotation"], "engine.Tensor");
    assert_eq!(make["returns"], "engine.Tensor");
    assert_eq!(
        item(items, "batches")["returns"],
        "tuple[remote.Row, engine.Tensor]"
    );
    assert_eq!(item(items, "arbitrary")["returns"], "t.factory()");
    assert_eq!(item(items, "empty")["returns"], "tuple[()]");
    let alternatives = &item(items, "convert")["overloads"];
    assert_eq!(alternatives[0]["returns"], "engine.Tensor");
    assert_eq!(alternatives[1]["returns"], "engine.Device");
    let members = &item(items, "Model")["members"];
    assert_eq!(item(members, "input")["returns"], "engine.Tensor");
    assert_eq!(item(members, "param")["returns"], "engine.nn.Parameter");
    assert_eq!(item(members, "layer")["returns"], "engine.nn.Module");
    let next = item(members, "next");
    assert_eq!(next["returns"], "list[engine.Tensor]");
    assert_eq!(
        next["parameters"][0]["annotation"],
        "typing.Literal['t.Tensor']"
    );
    let map = item(members, "map");
    assert_eq!(
        map["parameters"][0]["annotation"],
        "typing.Callable[[engine.Tensor, engine.Device], engine.Tensor]"
    );
    assert_eq!(
        map["returns"],
        "typing.Annotated[engine.Tensor, 't.Tensor']"
    );
    let network = &item(items, "Network")["members"];
    assert_eq!(item(items, "Network")["qualified"], "adapter.other.Network");
    assert_eq!(item(network, "run")["returns"], "remote.Tensor");
    // An external class must never bind the local class of the same name.
    let text = static_interface(
        &key(dir.path(), "adapter"),
        Duration::from_secs(10),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(text.contains("fn make(value: any) -> any"), "{text}");
    assert!(!dir.path().join("executed").exists());
}

#[test]
fn renamed_sibling_classes_keep_the_origin_of_self_references_in_both_interfaces() {
    let directory = tempdir().unwrap();
    let package = directory.path().join("dataset");
    fs::create_dir(&package).unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from .rows import Row as Record
class Row:
    def unrelated(self) -> int: ...
"#,
    )
    .unwrap();
    fs::write(
        package.join("rows.py"),
        r#"from __future__ import annotations
class Row:
    parent: Row
    def __init__(self):
        self.next: Row = self
    def clone(self) -> Row: ...
    def same(self, item: Row) -> bool: ...
    def group(self) -> list["Row"]: ...
    @property
    def source(self) -> Row: ...
"#,
    )
    .unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    for data in [
        declarations(directory.path(), "dataset"),
        metadata(directory.path(), "dataset"),
    ] {
        let record = item(&data["items"], "Record");
        assert_eq!(record["qualified"], "dataset.rows.Row");
        let members = &record["members"];
        for name in ["parent", "next", "clone", "source"] {
            let field = item(members, name);
            assert_eq!(field["returns"], "dataset.rows.Row", "{field}");
        }
        assert_eq!(
            item(members, "same")["parameters"][0]["annotation"],
            "dataset.rows.Row"
        );
        assert_eq!(item(members, "group")["returns"], "list[dataset.rows.Row]");
    }
    let job = key(directory.path(), "dataset");
    let stub = static_interface(&job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap();
    for text in [stub, checked(&job)] {
        for expected in [
            "fn clone() -> Record",
            "fn same(item: Record) -> bool",
            "fn group() -> Array<Record>",
            "let parent: Record",
            "const source: Record",
        ] {
            assert!(text.contains(expected), "missing {expected} in {text}");
        }
        assert!(!text.contains("fn clone() -> Row"), "{text}");
    }
}

#[test]
fn live_constructor_hints_require_the_current_global_class_identity() {
    let directory = tempdir().unwrap();
    let package = directory.path().join("dataset");
    fs::create_dir(&package).unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from .rows import Row as Record, Saved as Legacy, Replacement
class Row: ...
class Stale: ...
"#,
    )
    .unwrap();
    fs::write(
        package.join("rows.py"),
        r#"class Row:
    def inferred(self): return Row()
    def parameter(self, Row): return Row()
    def reassigned(self):
        Row = Replacement
        return Row()
    def changing(self):
        global Row
        Row = Replacement
        return Row()
class Stale:
    def rebound(self): return Stale()
    def original(self): return Saved()
Saved = Stale
class Replacement: ...
Stale = Replacement
"#,
    )
    .unwrap();
    let data = metadata(directory.path(), "dataset");
    let record = &item(&data["items"], "Record")["members"];
    let inferred = item(record, "inferred");
    assert_eq!(inferred["returns"], "dataset.rows.Row");
    assert_eq!(inferred["return_hint_only"], true);
    for name in ["parameter", "reassigned", "changing"] {
        assert!(item(record, name)["returns"].is_null(), "{record}");
    }
    let legacy = item(&data["items"], "Legacy");
    assert!(legacy["qualified"].is_null(), "{legacy}");
    assert_eq!(
        item(&legacy["members"], "rebound")["returns"],
        "dataset.rows.Replacement"
    );
    assert!(item(&legacy["members"], "original")["returns"].is_null());
    let text = checked(&key(directory.path(), "dataset"));
    assert!(text.contains("fn inferred() -> any"), "{text}");
}

#[test]
fn ambiguous_or_shadowed_names_do_not_capture_external_aliases() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("shadow.pyi"),
        r#"
import first as t
import second as t
import third as duplicate
if flag:
    duplicate = other
from outside import Row as T
from outside import Result as R
class R: ...
type Numeric = int
class Local[T]:
    def echo(self, x: T) -> T: ...
class Generic[Numeric]:
    def echo(self, x: Numeric) -> Numeric: ...
class Holder:
    T = "not a type"
    field: T
def holder[T](v: T) -> T: ...
def concrete(v: T) -> T: ...
def unknown() -> t.Row: ...
def conditional() -> duplicate.Row: ...
def local() -> R: ...
"#,
    )
    .unwrap();
    let data = declarations(dir.path(), "shadow");
    let items = &data["items"];
    assert_eq!(item(items, "unknown")["returns"], "t.Row");
    assert_eq!(item(items, "conditional")["returns"], "duplicate.Row");
    assert_eq!(item(items, "local")["returns"], "R");
    assert_eq!(item(items, "holder")["returns"], "T");
    assert_eq!(item(items, "concrete")["returns"], "outside.Row");
    assert_eq!(
        item(&item(items, "Local")["members"], "echo")["returns"],
        "T"
    );
    assert_eq!(
        item(&item(items, "Generic")["members"], "echo")["returns"],
        "Numeric"
    );
    assert_eq!(
        item(&item(items, "Holder")["members"], "field")["returns"],
        "T"
    );
}

#[test]
fn coroutine_metadata_distinguishes_call_results_from_awaited_results() {
    let dir = tempdir().unwrap();
    let package = dir.path().join("jobs");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"
from typing import AsyncIterator, Iterator
class Job:
    async def run(self) -> str: ...
    @property
    async def text(self) -> str: ...
    async def __call__(self) -> int: ...
    async def stream(self) -> AsyncIterator[str]:
        if True:
            yield "ready"
async def load() -> Job:
    def nested():
        yield Job()
    return Job()
async def relay(x):
    return x
def iterate() -> Iterator[str]:
    yield "ready"
worker = Job()
"#,
    )
    .unwrap();
    for data in [
        declarations(dir.path(), "jobs"),
        metadata(dir.path(), "jobs"),
    ] {
        let items = &data["items"];
        let members = &item(items, "Job")["members"];
        for entry in [
            item(items, "load"),
            item(items, "relay"),
            item(members, "run"),
            item(members, "text"),
            item(members, "__call__"),
        ] {
            assert_eq!(entry["async"], true, "{entry}");
            assert!(entry["return_parameter"].is_null(), "{entry}");
        }
        assert_eq!(item(members, "text")["returns"], "any");
        assert_eq!(item(members, "text")["awaited"], "str");
        assert!(matches!(
            item(items, "load")["returns"].as_str(),
            Some("Job" | "jobs.Job")
        ));
        assert_ne!(item(members, "stream")["async"], true);
        assert_ne!(item(items, "iterate")["async"], true);
        if data["declarations"] != true {
            assert_eq!(item(items, "worker")["async"], true);
        }
    }
    let job = key(dir.path(), "jobs");
    let stub = static_interface(&job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap();
    for text in [stub, checked(&job)] {
        for expected in ["fn load() -> any", "fn run() -> any", "const text: any"] {
            assert!(text.contains(expected), "missing {expected} in {text}");
        }
    }
}

#[test]
fn reports_binding_overloads_protocols_and_generic_parameters_without_calling_objects() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("inventory.py"),
        r#"
from __future__ import annotations
from typing import overload, Iterator

class Record[T]:
    def __init__(self, value: T):
        self.value = value
        self.serial: int = 0
    def __getitem__(self, n: int, /) -> T: ...
    def __iter__(self) -> Iterator[T]: ...
    def __radd__(self, other: T) -> Record[T]: ...
    def __lt__(self, other: T) -> Record[bool]:
        raise AssertionError("comparison must not run during inspection")
    @classmethod
    def make(cls, data: T) -> Record[T]: ...
    @staticmethod
    def clean(self: str, /) -> str: ...
    @property
    def sample(self) -> T:
        open('property-called', 'w').close()
    def mutate(self):
        return self
    def __call__(self, item: T, *, n: int = 1) -> T:
        """Select a value.

        Args:
            item: The selected value.
            n: Repeat count.
        """
        return item

class Child(Record): pass
instance = Child("a")

@overload
def choose(x: int) -> str: ...
@overload
def choose(x: str) -> int: ...
def choose(x):
    """Select the other representation.

    :param x: Key to convert.
    """
    return str(x) if isinstance(x, int) else int(x)

def identity(x):
    return x
def typed[T](thing: T) -> T: ...
"#,
    )
    .unwrap();
    let data = metadata(dir.path(), "inventory");
    let items = &data["items"];
    let record = item(items, "Record");
    assert_eq!(record["type_parameters"][0], "T");
    assert_eq!(record["parameters"][0]["name"], "value");
    assert_eq!(item(items, "typed")["type_parameters"][0], "T");
    let members = &item(items, "Child")["members"];
    let call = item(members, "__call__");
    assert_eq!(call["binding"], "instance");
    assert_eq!(call["parameters"][0]["doc"], "The selected value.");
    assert_eq!(call["parameters"][1]["kind"], "KEYWORD_ONLY");
    assert_eq!(call["parameters"][1]["optional"], true);
    assert_eq!(item(members, "__getitem__")["returns"], "T");
    assert_eq!(item(members, "__iter__")["returns"], "Iterator[T]");
    assert_eq!(item(members, "__radd__")["returns"], "Record[T]");
    assert_eq!(item(members, "__lt__")["returns"], "Record[bool]");
    assert!(
        !members
            .as_array()
            .unwrap()
            .iter()
            .any(|member| member["name"] == "__gt__")
    );
    assert_eq!(item(members, "make")["binding"], "class");
    assert_eq!(item(members, "make")["parameters"][0]["name"], "data");
    assert_eq!(item(members, "clean")["binding"], "static");
    assert_eq!(item(members, "clean")["parameters"][0]["name"], "self");
    assert_eq!(item(members, "value")["returns"], "T");
    assert_eq!(item(members, "serial")["returns"], "int");
    assert_eq!(item(members, "sample")["readonly"], true);
    assert_eq!(item(members, "mutate")["returns"], "Self");
    assert_eq!(item(items, "instance")["instance_type"], "Child");
    assert_eq!(item(items, "identity")["return_parameter"], "x");
    let alternatives = &item(items, "choose")["overloads"];
    assert_eq!(alternatives[0]["returns"], "str");
    assert_eq!(alternatives[1]["returns"], "int");
    assert_eq!(alternatives[0]["parameters"][0]["doc"], "Key to convert.");
    assert!(!dir.path().join("property-called").exists());
}

#[test]
fn live_reexports_keep_only_matching_stubs_and_resolve_the_defining_namespace() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("base_model.py"),
        r#"
from __future__ import annotations
import left_model as data
class Base:
    def read(self): ...
    def row(self) -> data.Row: ...
    def unknown(self) -> data.Missing: ...
    def opaque(self) -> data.resolve(): ...
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("base_model.pyi"),
        r#"
class Base:
    def read(self) -> str: ...
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("right_model.py"),
        r#"
class Row: pass
import sys
data = sys.modules[__name__]
def wrap(function):
    from functools import wraps
    @wraps(function)
    def proxy(*args, **kwargs): return function(*args, **kwargs)
    return proxy
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("left_model.py"),
        r#"
class Meta(type): pass
class Row(metaclass=Meta): pass
def __getattr__(name):
    if name in ("Missing", "resolve"):
        open("evaluated", "w").close()
    raise AttributeError(name)
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("adapters.py"),
        r#"
from __future__ import annotations
from base_model import Base
import right_model as data
class Rebound(Base):
    read = Base.read
    alias = Base.read
    row = Base.row
    wrapped = data.wrap(Base.row)
class Local(Base):
    read = Base.read
    def row(self) -> data.Row: ...
class Replaced(Base):
    def read(self): ...
class Other(Base):
    data = object()
def imported() -> data.Row: ...
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("adapters.pyi"),
        r#"
class Local:
    def read(self) -> bool: ...
"#,
    )
    .unwrap();
    let data = metadata(dir.path(), "adapters");
    let items = &data["items"];
    let method = |class: &str, name: &str| item(&item(items, class)["members"], name);
    for name in ["read", "alias"] {
        assert_eq!(method("Rebound", name)["returns"], "str");
    }
    assert_eq!(method("Local", "read")["returns"], "bool");
    assert!(method("Replaced", "read")["returns"].is_null());
    for (class, name) in [("Rebound", "row"), ("Rebound", "wrapped"), ("Other", "row")] {
        assert_eq!(
            method(class, name)["returns"],
            "left_model.Row",
            "{class}.{name}"
        );
        assert!(
            method(class, name)["signature"]
                .as_str()
                .unwrap()
                .contains("data.Row")
        );
    }
    assert_eq!(method("Local", "row")["returns"], "right_model.Row");
    assert_eq!(item(items, "imported")["returns"], "right_model.Row");
    assert_eq!(method("Rebound", "unknown")["returns"], "data.Missing");
    assert_eq!(method("Rebound", "opaque")["returns"], "data.resolve()");
    assert!(!dir.path().join("evaluated").exists());
}

#[test]
fn live_callable_forms_follow_proven_aliases_and_keep_original_labels() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("renamed.py"),
        r#"
from __future__ import annotations
from typing import Callable as Transform
import collections.abc as protocol
from typing import Literal, overload

class Row: pass
def adapt(f: Transform[[Row], str]) -> protocol.Callable[[str], Row]: ...
def maybe(f: protocol.Callable[[int, Row], str] | None = None): ...
def factory() -> Transform[[Transform[[Row], str]], protocol.Callable[..., Row]]: ...
def quoted() -> Literal["Transform[[Row], str]"]: ...
def annotation() -> Literal["Transform"]: ...
@overload
def choose(f: Transform[[Row], str]) -> int: ...
@overload
def choose(f: Transform[[int], str]) -> str: ...
def choose(f): ...

class Unknown:
    def __getattr__(self, name):
        if name == "Callable":
            open("evaluated", "w").close()
        raise AttributeError(name)
    def __eq__(self, other):
        open("compared", "w").close()
        return True
dynamic = Unknown()
def uncertain(f: dynamic.Callable[[Row], str]) -> dynamic[[int], Row]: ...
def generic[Transform](value: Transform[int]) -> Transform[Row]: ...
"#,
    )
    .unwrap();
    let data = metadata(dir.path(), "renamed");
    let items = &data["items"];
    let adapt = item(items, "adapt");
    assert_eq!(
        adapt["parameters"][0]["annotation"],
        "typing.Callable[[Row], str]"
    );
    assert_eq!(adapt["returns"], "collections.abc.Callable[[str], Row]");
    assert!(
        adapt["signature"]
            .as_str()
            .unwrap()
            .contains("protocol.Callable")
    );
    assert!(
        adapt["parameters"][0]["label"]
            .as_str()
            .unwrap()
            .contains("Transform")
    );
    assert_eq!(
        item(items, "maybe")["parameters"][0]["annotation"],
        "collections.abc.Callable[[int, Row], str] | None"
    );
    assert_eq!(
        item(items, "factory")["returns"],
        "typing.Callable[[typing.Callable[[Row], str]], collections.abc.Callable[..., Row]]"
    );
    let literal = item(items, "quoted")["returns"].as_str().unwrap();
    assert!(literal.contains("Transform[[Row], str]"), "{literal}");
    assert_eq!(
        item(items, "annotation")["returns"],
        "typing.Literal['Transform']"
    );
    assert_eq!(
        item(items, "choose")["overloads"][1]["parameters"][0]["annotation"],
        "typing.Callable[[int], str]"
    );
    let uncertain = item(items, "uncertain");
    assert_eq!(
        uncertain["parameters"][0]["annotation"],
        "dynamic.Callable[[Row], str]"
    );
    assert_eq!(uncertain["returns"], "dynamic[[int], Row]");
    assert_eq!(item(items, "generic")["returns"], "Transform[Row]");
    assert!(!dir.path().join("evaluated").exists());
    assert!(!dir.path().join("compared").exists());
}

#[test]
fn method_type_variables_belong_to_the_receiver_or_the_selected_callback() {
    let directory = tempdir().unwrap();
    let package = directory.path().join("transforms");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"
from __future__ import annotations
from typing import Callable as Fn, Generic as Template, TypeVar as Var, overload, Literal
T = Var("T")
R = Var("R")
S = Var("S")
class Batch(Template[T]):
    def __init__(self, item: T) -> None: ...
    def visit(self, f: Fn[[T], R]) -> R: ...
    def first(self) -> T: ...
    def labels(self, R: int, kind: Literal["S"], default=R) -> T: ...
    def typed[U](self, fn: Fn[[T], U]) -> U: ...
    @overload
    def choose(self, n: int, f: Fn[[T], R]) -> R: ...
    @overload
    def choose(self, n: str, f: Fn[[T], S]) -> S: ...
    def choose(self, n, f): ...
class Child(Batch[int]): ...
def apply(x: T, f: Fn[[T], R]) -> R: ...
"#,
    )
    .unwrap();
    for data in [
        declarations(directory.path(), "transforms"),
        metadata(directory.path(), "transforms"),
    ] {
        let items = &data["items"];
        let batch = item(items, "Batch");
        assert_eq!(
            batch["type_parameters"],
            serde_json::json!(["T"]),
            "{batch}"
        );
        assert_eq!(
            item(items, "apply")["type_parameters"],
            serde_json::json!(["T", "R"])
        );
        for class in [batch, item(items, "Child")] {
            let members = &class["members"];
            for (method, names) in [
                ("visit", serde_json::json!(["R"])),
                ("typed", serde_json::json!(["U"])),
                ("choose", serde_json::json!(["R", "S"])),
                ("first", serde_json::Value::Null),
                ("labels", serde_json::Value::Null),
            ] {
                let member = item(members, method);
                assert_eq!(member["type_parameters"], names, "{member}");
            }
        }
    }
}

#[test]
fn adjacent_stubs_supply_overloads_and_properties_without_running_stub_expressions() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("typed_adapter.py"),
        r#"
def convert(*args, **kwargs): ...
class Output:
    def read(self, *args, **kwargs): ...
    @property
    def count(self):
        raise AssertionError
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("typed_adapter.pyi"),
        r#"
from typing import overload, Generic, TypeVar
Shape = TypeVar("Shape")
DType = TypeVar("DType")
@overload
def convert(x: int, /) -> str: ...
@overload
def convert(x: str, *, base: int = open("stub-called", "w")) -> int: ...
class Readable:
    def read(self, *, length: int = ...) -> str: ...
class Output(Readable, Generic[Shape, DType]):
    @property
    def count(self) -> int: ...
    @count.setter
    def count(self, value: int) -> None: ...
"#,
    )
    .unwrap();
    let data = metadata(dir.path(), "typed_adapter");
    let convert = item(&data["items"], "convert");
    assert_eq!(convert["overloads"].as_array().unwrap().len(), 2);
    assert_eq!(convert["overloads"][1]["parameters"][1]["name"], "base");
    assert_eq!(convert["overloads"][1]["parameters"][1]["optional"], true);
    assert_eq!(convert["signature_hint_only"], true);
    assert_ne!(convert["signature_known"], true);
    let output = item(&data["items"], "Output");
    assert_eq!(
        output["type_parameters"],
        serde_json::json!(["Shape", "DType"])
    );
    let members = &output["members"];
    assert_eq!(item(members, "count")["returns"], "int");
    assert_eq!(item(members, "read")["returns"], "str");
    let text = checked(&key(dir.path(), "typed_adapter"));
    assert!(text.contains("fn convert(*args: any, **kwargs: any) -> any"));
    assert!(!dir.path().join("stub-called").exists());
}

#[test]
fn transparent_delegation_guides_suggestions_but_does_not_tighten_static_stubs() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("dispatch.py"),
        r#"
class Proxy:
    def __call__(self, *args, **kwargs):
        return self._route(*args, **kwargs)
    def _route(self, *args, **kwargs):
        route = self.transform
        return route(*args, **kwargs)
class Filter(Proxy):
    def transform(self, value: str) -> int:
        return len(value)
"#,
    )
    .unwrap();
    let data = metadata(dir.path(), "dispatch");
    let call = item(&item(&data["items"], "Filter")["members"], "__call__");
    assert_eq!(call["parameters"][0]["name"], "value");
    assert_eq!(call["returns"], "int");
    assert_eq!(call["return_hint_only"], true);
    assert_ne!(call["signature_known"], true);
    let text = checked(&key(dir.path(), "dispatch"));
    assert!(!text.contains("fn __call__(value: str)"));
}

#[path = "python_inspect/records.rs"]
mod records;
#[path = "python_inspect/results.rs"]
mod results;
