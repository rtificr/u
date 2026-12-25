use super::*;

#[test]
fn sibling_result_fields_are_qualified_readonly_and_hidden_in_each_mode() {
    let dir = tempdir().unwrap();
    // Pass the same physical root to the static and live inspectors.
    let root = dir.path().canonicalize().unwrap();
    let package = root.join("dataset");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from typing import overload
class Row: ...
from . import results
def max(x: Row) -> "dataset.results.max": ...
@overload
def select() -> Row: ...
@overload
def select(dim: int) -> "dataset.results.max": ...
def select(*args): ...
def batch() -> "dataset.results.Batch": ...
def changed() -> "dataset.results.Changed": ...
async def later() -> "dataset.results.Later": ...
"#,
    )
    .unwrap();
    fs::write(
        package.join("results.py"),
        r#"from typing import NamedTuple
from dataset import Row
class max(tuple):
    @property
    def values(self): open("called", "w").close()
    @property
    def indices(self): raise AssertionError
    @property
    def writable(self): ...
    @writable.setter
    def writable(self, v): ...
class Batch(NamedTuple):
    sample: Row
class Changed(tuple):
    values = object()
class Later(tuple):
    @property
    def other(self): ...
"#,
    )
    .unwrap();
    let sidecar = package.join("results.pyi");
    fs::write(
        &sidecar,
        r#"from typing import NamedTuple
from dataset import Row as R
class max(tuple[R, int]):
    @property
    def values(self) -> R: ...
    @property
    def indices(self) -> int: ...
    @property
    def writable(self) -> int: ...
    @writable.setter
    def writable(self, v: int): ...
    def first(self) -> R: ...
class Batch(NamedTuple):
    sample: R
class Changed(tuple[int]):
    @property
    def values(self) -> int: ...
class Later(tuple[int]):
    @property
    def other(self) -> int: ...
open("stub", "w").close()
"#,
    )
    .unwrap();
    let job = key(&root, "dataset");
    let overlay = u_project::python_inspect::inspect_editor(
        &job,
        Duration::from_secs(10),
        &AtomicBool::new(false),
        true,
    )
    .unwrap();
    for data in [
        declarations(&root, "dataset"),
        metadata(&root, "dataset"),
        overlay,
    ] {
        let items = &data["items"];
        assert_eq!(item(items, "max")["kind"], "function");
        let selected = item(items, "select");
        assert!(selected["overloads"][0].get("tuple_hint").is_none());
        assert_eq!(
            selected["overloads"][1]["tuple_hint"],
            "tuple[dataset.Row, int]"
        );
        let results = &data["tuple_results"];
        let class = &results["dataset.results.max"];
        assert_eq!(class["qualified"], "dataset.results.max");
        assert_eq!(class["tuple_base"], "tuple[dataset.Row, int]");
        assert_eq!(class["members"].as_array().unwrap().len(), 2);
        let values = item(&class["members"], "values");
        assert_eq!(values["returns"], "dataset.Row");
        assert_eq!(values["kind"], "value");
        assert_eq!(values["readonly"], true);
        assert_eq!(values["source"].as_str(), sidecar.to_str());
        assert_eq!(values["line"], 4);
        let batch = &results["dataset.results.Batch"];
        assert_eq!(batch["named_tuple"], true);
        assert_eq!(item(&batch["members"], "sample")["returns"], "dataset.Row");
        // An overlay must honor the live replacement of the descriptor.
        assert_eq!(
            results.get("dataset.results.Changed").is_some(),
            data["declarations"] == true
        );
        assert!(results.get("dataset.results.Later").is_none());
    }
    for marker in ["called", "stub"] {
        assert!(!dir.path().join(marker).exists());
    }
}

#[test]
fn sibling_return_aliases_keep_their_source_labels_and_respect_local_scopes() {
    let dir = tempdir().unwrap();
    let package = dir.path().join("dataset");
    fs::create_dir(&package).unwrap();
    let module = package.join("__init__.pyi");
    let declarations_text = r#"from typing import overload
from . import results
from . import results as r
def direct() -> results.Pair: ...
def alias() -> "r.Pair": ...
def full() -> dataset.results.Pair: ...
def other() -> r.Other: ...
def generic[r]() -> r.Pair: ...
@overload
def choose(dim: int) -> r.Pair: ...
@overload
def choose(dim: str) -> str: ...
class Source:
    r = object()
    def rebound(self) -> r.Pair: ...
    def stable(self) -> results.Pair: ...
open("imported", "w").close()
"#;
    fs::write(&module, declarations_text).unwrap();
    fs::write(
        package.join("results.pyi"),
        r#"class Pair(tuple[int]):
    @property
    def field(self) -> int: ...
class Other: ...
open("stub", "w").close()
"#,
    )
    .unwrap();
    let data = declarations(dir.path(), "dataset");
    let items = &data["items"];
    for name in ["direct", "alias", "full"] {
        let function = item(items, name);
        assert_eq!(function["returns"], "dataset.results.Pair");
        assert_eq!(function["tuple_hint"], "tuple[int]");
    }
    assert_eq!(item(items, "alias")["signature"], "() -> r.Pair");
    assert_eq!(item(items, "other")["returns"], "r.Other");
    assert_eq!(item(items, "generic")["returns"], "r.Pair");
    let choose = item(items, "choose");
    assert!(choose["tuple_hint"].is_null());
    assert_eq!(choose["overloads"][0]["tuple_hint"], "tuple[int]");
    assert!(choose["overloads"][1]["tuple_hint"].is_null());
    let methods = &item(items, "Source")["members"];
    assert_eq!(item(methods, "rebound")["returns"], "r.Pair");
    assert_eq!(item(methods, "stable")["returns"], "dataset.results.Pair");
    let results = data["tuple_results"].as_object().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(
        results["dataset.results.Pair"]["members"][0]["name"],
        "field"
    );

    for (binding, name) in [
        ("class dataset: ...", "full"),
        ("if unknown: r = object()", "alias"),
        ("from . import other as r", "alias"),
        ("from unknown import *", "direct"),
    ] {
        fs::write(&module, format!("{declarations_text}\n{binding}\n")).unwrap();
        let data = declarations(dir.path(), "dataset");
        let value = item(&data["items"], name);
        assert!(value["tuple_hint"].is_null(), "{binding} {value}");
        assert_ne!(value["returns"], "dataset.results.Pair", "{binding}");
    }
    for marker in ["imported", "stub"] {
        assert!(!dir.path().join(marker).exists());
    }
}

#[test]
fn tuple_properties_reject_class_writes_and_replaced_attribute_access() {
    let dir = tempdir().unwrap();
    let package = dir.path().join("dataset");
    fs::create_dir(&package).unwrap();
    fs::write(
        package.join("__init__.pyi"),
        r#"from . import results
def good() -> results.Pair: ...
def bad() -> results.Replaced: ...
def intercepted() -> results.Intercepted: ...
"#,
    )
    .unwrap();
    fs::write(
        package.join("results.pyi"),
        r#"class Pair(tuple[int]):
    @property
    def current(self) -> int: ...
    @property
    def old(self) -> str: ...
    if replace: old = object()
class Replaced(tuple[int]):
    @property
    def field(self) -> int: ...
    field = object()
class Intercepted(tuple[int]):
    @property
    def field(self) -> int: ...
    __getattribute__ = object()
"#,
    )
    .unwrap();
    let data = declarations(dir.path(), "dataset");
    let results = data["tuple_results"].as_object().unwrap();
    assert_eq!(results.len(), 1);
    let members = results["dataset.results.Pair"]["members"]
        .as_array()
        .unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0]["name"], "current");
    for name in ["bad", "intercepted"] {
        assert!(item(&data["items"], name)["tuple_hint"].is_null());
    }
}

#[test]
fn overlay_tuple_aliases_require_the_same_live_return_and_descriptors() {
    let dir = tempdir().unwrap();
    let package = dir.path().join("dataset");
    fs::create_dir(&package).unwrap();
    fs::write(
        package.join("__init__.pyi"),
        r#"from . import results as r
def best() -> r.Pair: ...
def changed() -> r.Changed: ...
def contrary() -> r.Pair: ...
def missing() -> r.Pair: ...
def unknown() -> r.Unknown: ...
class Source:
    def row(self) -> r.Pair: ...
class Shadow:
    r = object()
    def row(self) -> r.Pair: ...
open("stub", "w").close()
"#,
    )
    .unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from . import results as r
def best() -> "r.Pair": ...
def changed() -> "r.Changed": ...
def contrary() -> str: ...
def unknown() -> "r.Unknown": ...
class Source:
    def row(self) -> "r.Pair": ...
class Shadow:
    def row(self) -> "r.Pair": ...
"#,
    )
    .unwrap();
    fs::write(
        package.join("results.pyi"),
        r#"class Pair(tuple[int]):
    @property
    def field(self) -> int: ...
class Changed(tuple[int]):
    @property
    def field(self) -> int: ...
"#,
    )
    .unwrap();
    fs::write(
        package.join("results.py"),
        r#"class Pair(tuple):
    @property
    def field(self): open("called", "w").close()
class Changed(tuple):
    field = object()
"#,
    )
    .unwrap();
    let data = u_project::python_inspect::inspect_editor(
        &key(dir.path(), "dataset"),
        Duration::from_secs(10),
        &AtomicBool::new(false),
        true,
    )
    .unwrap();
    let items = &data["items"];
    assert_eq!(item(items, "best")["signature"], "() -> r.Pair");
    let row = |name| item(&item(items, name)["members"], "row");
    for value in [item(items, "best"), row("Source")] {
        assert_eq!(value["returns"], "dataset.results.Pair");
        assert_eq!(value["tuple_hint"], "tuple[int]");
    }
    for (value, expected) in [
        (item(items, "changed"), "r.Changed"),
        (item(items, "contrary"), "r.Pair"),
        (item(items, "missing"), "r.Pair"),
        (item(items, "unknown"), "r.Unknown"),
        (row("Shadow"), "r.Pair"),
    ] {
        assert_eq!(value["returns"], expected);
        assert!(value["tuple_hint"].is_null());
    }
    let results = data["tuple_results"].as_object().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(
        results["dataset.results.Pair"]["members"][0]["name"],
        "field"
    );
    assert!(!data.to_string().contains("_tuple_candidate"));
    for marker in ["called", "stub"] {
        assert!(!dir.path().join(marker).exists());
    }
}

#[cfg(unix)]
#[test]
fn static_result_stubs_accept_aliases_only_above_the_selected_directory() {
    use std::os::unix::fs::symlink;

    let dir = tempdir().unwrap();
    let actual = dir.path().join("actual");
    let root = actual.join("project");
    let package = root.join("dataset-stubs/child");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("__init__.pyi"),
        r#"from . import results, linked
def best() -> dataset.child.results.Pair: ...
def blocked() -> dataset.child.linked.Pair: ...
"#,
    )
    .unwrap();
    fs::write(
        package.join("results.pyi"),
        "class Pair(tuple[int]):\n    @property\n    def field(self) -> int: ...\n",
    )
    .unwrap();
    symlink("results.pyi", package.join("linked.pyi")).unwrap();
    let alias = dir.path().join("alias");
    symlink(&actual, &alias).unwrap();
    let selected = alias.join("project");
    let data = declarations(&selected, "dataset.child");
    let pair = &data["tuple_results"]["dataset.child.results.Pair"];
    assert_eq!(pair["tuple_base"], "tuple[int]");
    let source = selected.join("dataset-stubs/child/results.pyi");
    assert_eq!(
        item(&pair["members"], "field")["source"].as_str(),
        source.to_str()
    );
    assert!(data["tuple_results"]["dataset.child.linked.Pair"].is_null());

    let linked_root = dir.path().join("linked_root");
    symlink(&root, &linked_root).unwrap();
    for path in [linked_root, alias.join("../actual/project")] {
        assert!(declarations(&path, "dataset.child")["tuple_results"].is_null());
    }
}

#[test]
fn static_tuple_results_never_discover_files_from_return_annotation_text() {
    let dir = tempdir().unwrap();
    let package = dir.path().join("dataset");
    fs::create_dir(&package).unwrap();
    fs::write(
        package.join("__init__.pyi"),
        r#"from . import absent, implementation, linked, invalid
def a() -> dataset.absent.Result: ...
def b() -> dataset.implementation.Result: ...
def c() -> dataset.linked.Result: ...
def d() -> dataset.invalid.Result: ...
def e() -> dataset.unlisted.Result: ...
def f() -> "dataset...outside.Result": ...
"#,
    )
    .unwrap();
    let result = r#"class Result(tuple[int]):
    @property
    def field(self) -> int: ...
open("executed", "w").close()
"#;
    fs::write(package.join("implementation.py"), result).unwrap();
    fs::write(package.join("unlisted.pyi"), result).unwrap();
    fs::write(
        package.join("invalid.pyi"),
        format!("property = object()\n{result}"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        let outside = tempdir().unwrap();
        let target = outside.path().join("outside.pyi");
        fs::write(&target, result).unwrap();
        std::os::unix::fs::symlink(&target, package.join("linked.pyi")).unwrap();
        assert!(declarations(dir.path(), "dataset")["tuple_results"].is_null());
    }
    let data = declarations(dir.path(), "dataset");
    assert!(data["tuple_results"].is_null());
    for name in ["a", "b", "c", "d", "e", "f"] {
        assert!(item(&data["items"], name)["tuple_hint"].is_null());
    }
    assert!(!dir.path().join("executed").exists());
}

#[test]
fn opaque_native_overloads_resolve_only_proven_primitive_aliases() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("typeset.py"),
        r#"from builtins import int as Dimension, bool as Flag
class _float: ...
def __getattr__(name):
    open("hook", "w").close()
    raise AttributeError(name)
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("unloaded.py"),
        "open('imported', 'w').close()\nArg = int\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("adapter.py"),
        r#"import typeset as _types
def max(*args, **kwargs): ...
def nested(*args, **kwargs): ...
class Shadow:
    def method(self, *args, **kwargs): ...
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("adapter.pyi"),
        r#"from typing import Literal, overload
from typeset import Dimension as _int, Flag, _float, Unknown
from unloaded import Arg
@overload
def max(other: _float) -> str: ...
@overload
def max(dim: _int, keep: Flag = False) -> _int: ...
def nested(x: list[_int], code: Literal["_int"], missing: Unknown, old: Arg) -> Flag: ...
class Shadow:
    _int: type
    def method(self, x: _int) -> _int: ...
"#,
    )
    .unwrap();
    let data = metadata(dir.path(), "adapter");
    let items = &data["items"];
    let overloads = &item(items, "max")["overloads"];
    assert_eq!(overloads[0]["parameters"][0]["annotation"], "_float");
    let dim = &overloads[1];
    assert_eq!(dim["parameters"][0]["label"], "dim: _int");
    assert_eq!(dim["parameters"][0]["annotation"], "int");
    assert_eq!(dim["parameters"][1]["annotation"], "bool");
    assert_eq!(dim["returns"], "int");
    let nested = &item(items, "nested")["parameters"];
    for (i, expected) in ["list[int]", "Literal['_int']", "Unknown", "Arg"]
        .iter()
        .enumerate()
    {
        assert_eq!(nested[i]["annotation"], *expected);
    }
    let method = item(&item(items, "Shadow")["members"], "method");
    assert_eq!(method["parameters"][0]["annotation"], "_int");
    assert_eq!(method["returns"], "_int");
    assert!(!dir.path().join("hook").exists());
    assert!(!dir.path().join("imported").exists());
}

#[test]
fn type_checking_exports_need_unique_native_identity_and_a_direct_stub() {
    let dir = tempdir().unwrap();
    let package = dir.path().canonicalize().unwrap().join("tools");
    let tables = package.join("_native");
    fs::create_dir_all(&tables).unwrap();
    fs::write(
        package.join("__init__.py"),
        r#"from typing import TYPE_CHECKING as TC
from . import _native
from . import _direct
if TC:
    from tools._native.table import *
    from ._native.second import *
    from ._native.missing import *
    from ._native.mutable import *
    from ._direct import *
class Row: ...
globals().update(max=max, min=min, altered=min, hidden=max, conflict=max, probe=max,
                 certain=len, decorated=max, extra=max, maybe=max, unknown=max)
"#,
    )
    .unwrap();
    fs::write(
        package.join("_native.py"),
        r#"import builtins as b
class Descriptor:
    def __get__(self, *args): open("descriptor", "w").close()
class Table:
    __slots__ = ()
    max = staticmethod(b.max)
    min = staticmethod(b.min)
    altered = staticmethod(b.max)
    hidden = staticmethod(b.max)
    conflict = staticmethod(b.max)
    decorated = staticmethod(b.max)
    probe = Descriptor()
    certain = staticmethod(b.len)
table = Table()
class Second:
    conflict = staticmethod(b.max)
second = Second
class Mutable:
    maybe = staticmethod(b.max)
mutable = Mutable()
def __getattr__(name):
    open("hook", "w").close()
    raise AttributeError(name)
"#,
    )
    .unwrap();
    fs::write(
        tables.join("table.pyi"),
        r#"from typing import overload
from tools import Row
__all__ = ["max", "min", "altered", "conflict", "decorated", "certain", "probe"]
@overload
def max(x: Row) -> Row: ...
@overload
def max(x: Row, dim: int) -> tuple[Row, Row]: ...
def min(input: Row) -> Row: ...
def altered(x: bool) -> float: ...
def hidden(x: bool) -> float: ...
def conflict(x: bool) -> float: ...
def probe(x: bool) -> float: ...
def certain(x: bool) -> float: ...
@custom
def decorated(x: bool) -> float: ...
open("stub", "w").close()
"#,
    )
    .unwrap();
    for (table, name) in [
        ("second", "conflict"),
        ("missing", "unknown"),
        ("mutable", "maybe"),
    ] {
        fs::write(
            tables.join(format!("{table}.pyi")),
            format!("def {name}(x: str) -> float: ...\n"),
        )
        .unwrap();
    }
    fs::write(package.join("_direct.py"), "extra = max\n").unwrap();
    fs::write(
        package.join("_direct.pyi"),
        "def extra(x: int) -> Row: ...\n",
    )
    .unwrap();
    let data = metadata(dir.path(), "tools");
    let items = &data["items"];
    let max = item(items, "max");
    assert_eq!(max["overloads"].as_array().unwrap().len(), 2);
    assert_eq!(max["overloads"][1]["parameters"][1]["annotation"], "int");
    assert_eq!(max["signature_hint_only"], true);
    assert!(max["returns"].is_null());
    let min = item(items, "min");
    assert_eq!(min["signature"], "(input: Row) -> Row");
    assert_eq!(min["signature_known"], true);
    assert_eq!(min["source"].as_str(), tables.join("table.pyi").to_str());
    assert_eq!(item(items, "extra")["returns"], "Row");
    for name in [
        "hidden",
        "altered",
        "probe",
        "decorated",
        "certain",
        "conflict",
        "maybe",
        "unknown",
    ] {
        let value = item(items, name);
        assert!(value["source"].is_null(), "{value}");
        assert_ne!(value["returns"], "float", "{value}");
    }
    for marker in ["hook", "stub", "descriptor"] {
        assert!(!dir.path().join(marker).exists(), "{marker}");
    }
}
