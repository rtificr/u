use super::*;

fn package(directory: &Path, module: &str, code: &str) -> Key {
    let package = directory.join(module);
    fs::create_dir(&package).unwrap();
    fs::write(package.join("__init__.py"), code).unwrap();
    fs::write(package.join("py.typed"), "").unwrap();
    key(directory, module)
}

fn inspection_modes(job: &Key) -> [serde_json::Value; 3] {
    let editor = u_project::python_inspect::inspect_editor(
        job,
        Duration::from_secs(10),
        &AtomicBool::new(false),
        true,
    )
    .unwrap();
    [
        declarations(&job.directory, &job.module),
        metadata(&job.directory, &job.module),
        editor,
    ]
}

fn stubs(job: &Key) -> [String; 2] {
    [
        static_interface(job, Duration::from_secs(10), &AtomicBool::new(false)).unwrap(),
        checked(job),
    ]
}

#[test]
fn named_tuple_fields_and_constructor_share_one_order_and_one_default_boundary() {
    let dir = tempdir().unwrap();
    let job = package(
        dir.path(),
        "rows",
        r#"from __future__ import annotations
import typing as t
from typing import NamedTuple as NT, TypeVar, Generic as G

T = TypeVar("T")
class Item:
    score: float
@t.final
class Row(NT, G[T]):
    unit = "samples"
    value: T
    name: str = "private"
    def first(self) -> T: return self.value
class Batch[T](t.NamedTuple):
    rows: t.Annotated[list[Row[T]], "ordered"]
    sample: Item | None = None
class Reordered(t.NamedTuple):
    item: Item
    def __iter__(self): return iter(())
class Hidden:
    def __repr__(self):
        open("repr-ran", "w").close()
        raise AssertionError
class Safe(NT):
    arg: object = Hidden()
Pair = NT("Pair", [("count", int), ("row", Row[Item])])
"#,
    );
    for data in inspection_modes(&job) {
        let row = item(&data["items"], "Row");
        assert_eq!(row["named_tuple"], true);
        assert_eq!(row["signature_known"], true);
        assert_eq!(row["type_parameters"], serde_json::json!(["T"]));
        assert_eq!(row["tuple_base"], "tuple[T, str]");
        let params = row["parameters"].as_array().unwrap();
        assert_eq!(params.len(), 2);
        for (pos, (name, typ)) in [("value", "T"), ("name", "str")].into_iter().enumerate() {
            let param = &params[pos];
            assert_eq!(param["name"], name);
            assert_eq!(param["annotation"], typ);
            assert_eq!(param["kind"], "POSITIONAL_OR_KEYWORD");
            assert_eq!(param["optional"] == true, pos == 1);
            let field = item(&row["members"], name);
            assert_eq!(field["readonly"], true);
            assert_eq!(field["returns"], typ);
        }
        assert_eq!(item(&row["members"], "first")["returns"], "T");
        assert_eq!(
            item(&data["items"], "Batch")["tuple_base"],
            "tuple[list[Row[T]], Item | None]"
        );
        assert_eq!(
            item(&data["items"], "Pair")["tuple_base"],
            "tuple[int, Row[Item]]"
        );
        assert!(
            item(&data["items"], "Reordered")
                .get("tuple_base")
                .is_none()
        );
        let safe = item(&data["items"], "Safe");
        assert_eq!(safe["parameters"][0]["optional"], true);
        assert!(!row["signature"].to_string().contains("private"));
    }
    for text in stubs(&job) {
        for expected in [
            "class Row<T> {",
            "fn init(value: T, name: str = ...) -> ()",
            "const value: T",
            "const name: str",
            "fn first() -> T",
            "class Batch<T> {",
            "const rows: Array<Row<T>>",
            "fn init(count: int, row: Row<Item>) -> ()",
        ] {
            assert!(text.contains(expected), "missing {expected} in\n{text}");
        }
        assert!(!text.contains("private"));
        accepts(
            "rows",
            &text,
            r#"
let row = api.Row(3)
let name: str = row.name
let n: int = row.first()
let batch = api.Batch([row])
let value: int = batch.rows[0].value
let labeled = api.Row(value: false, name: "sample")
"#,
        );
        for invalid in [
            "api.Row()",
            "api.Row(2, name: false)",
            "api.Row(2, extra: 1)",
            "let row = api.Row(2)\nrow.value = 3",
        ] {
            assert!(
                !check_import("rows", &text, invalid).problems.is_empty(),
                "{invalid}"
            );
        }
    }
    assert!(!dir.path().join("repr-ran").exists());
}

#[test]
fn typed_dicts_have_declared_keys_and_dict_behavior_without_nominal_classes() {
    let dir = tempdir().unwrap();
    let job = package(
        dir.path(),
        "config",
        r#"from __future__ import annotations
import typing as t
from typing import TypedDict as TD, NotRequired as Opt, Required as R, ReadOnly as RO, Annotated
class Item: pass
class Row[T](t.NamedTuple):
    value:T
class Batch[T](TD, total=False):
    row: R[Row[T]]
    label: RO[Opt[str]]
    weight: Annotated[RO[R[float]], "private"]
    skip: bool
@t.final
class Train(Batch[Item]):
    epochs: int
class Raw(Batch):
    version: int
Info = t.TypedDict("Info", {"x-id": Item, "a b": Opt[RO[str]], "class": int, "get": bool})
def read(config: Train) -> Batch[Item]: ...
def save(data: Info) -> None: ...
"#,
    );
    for data in inspection_modes(&job) {
        for name in ["Batch", "Train", "Raw", "Info"] {
            let class = item(&data["items"], name);
            assert_eq!(class["typed_dict"], true);
            let methods = &class["members"];
            assert!(
                methods
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|entry| { entry["kind"] == "function" && entry["name"] != "__init__" })
            );
            let get = item(methods, "get");
            assert_eq!(get["binding"], "instance");
            assert_eq!(get["signature_known"], true);
            assert_eq!(get["parameters"][0]["name"], "key");
            assert_eq!(get["parameters"][0]["kind"], "POSITIONAL_ONLY");
            assert_eq!(get["parameters"][1]["name"], "default");
            assert_eq!(get["parameters"][1]["kind"], "POSITIONAL_ONLY");
            assert_eq!(get["parameters"][1]["optional"], true);
            assert_eq!(item(methods, "fromkeys")["binding"], "class");
            assert_eq!(item(methods, "pop")["kind"], "function");
            assert!(class.get("parameters").is_none(), "{class}");
            assert!(class.get("signature").is_none());
        }
        let batch = &item(&data["items"], "Batch")["typed_dict_keys"];
        let train = &item(&data["items"], "Train")["typed_dict_keys"];
        let raw = &item(&data["items"], "Raw")["typed_dict_keys"];
        assert_eq!(item(batch, "row")["returns"], "Row[T]");
        assert_eq!(item(train, "row")["returns"], "Row[Item]");
        assert_eq!(item(raw, "row")["returns"], "Row[Any]");
        for (key, typ, required, readonly) in [
            ("row", "Row[Item]", true, false),
            ("label", "str", false, true),
            ("weight", "float", true, true),
            ("skip", "bool", false, false),
            ("epochs", "int", true, false),
        ] {
            let field = item(train, key);
            assert_eq!(field["returns"], typ);
            assert_eq!(field["required"], required);
            assert_eq!(field["readonly"] == true, readonly);
            assert!(field["line"].is_number());
        }
        let info = &item(&data["items"], "Info")["typed_dict_keys"];
        assert_eq!(item(info, "x-id")["returns"], "Item");
        assert_eq!(item(info, "a b")["returns"], "str");
        assert_eq!(item(info, "class")["returns"], "int");
        assert_eq!(item(info, "get")["returns"], "bool");
    }
    for text in stubs(&job) {
        for expected in [
            "fn Batch(*args: any, **kwargs: any) -> Dict<str, any>",
            "fn read(config: Dict<str, any>) -> Dict<str, any>",
            "fn save(data: Dict<str, any>) -> ()",
        ] {
            assert!(text.contains(expected), "missing {expected} in\n{text}");
        }
        assert!(!text.contains("class Train"));
        accepts(
            "config",
            &text,
            r#"
let cfg = api.Train(epochs: 2)
let value = cfg["epochs"]
let batch = api.read(cfg)
api.save(api.Info({"x-id": 1}))
"#,
        );
        assert!(
            !check_import("config", &text, "let bad = api.Train().epochs")
                .problems
                .is_empty()
        );
    }
}

#[test]
fn reexported_records_resolve_sibling_types_in_fields_parameters_and_tuple_slots() {
    let dir = tempdir().unwrap();
    let job = package(
        dir.path(),
        "dataset",
        r#"from .models import Item as Example, Row as Prediction, Config as Settings
class Item: pass
class Train(Settings[Example]):
    epochs: int
"#,
    );
    fs::write(
        dir.path().join("dataset/models.py"),
        r#"from typing import NamedTuple, TypedDict
class Item:
    label: str
type Label = Item
class Row(NamedTuple):
    sample: Label
class Config[T](TypedDict):
    prediction: Row
    item: T
"#,
    )
    .unwrap();
    for data in inspection_modes(&job) {
        let pred = item(&data["items"], "Prediction");
        assert_eq!(pred["qualified"], "dataset.models.Row");
        assert_eq!(pred["tuple_base"], "tuple[dataset.models.Item]");
        assert_eq!(pred["parameters"][0]["annotation"], "dataset.models.Item");
        assert_eq!(
            item(&pred["members"], "sample")["returns"],
            "dataset.models.Item"
        );
        let settings = item(&data["items"], "Settings");
        assert_eq!(
            item(&settings["typed_dict_keys"], "prediction")["returns"],
            "dataset.models.Row"
        );
        let train = &item(&data["items"], "Train")["typed_dict_keys"];
        assert_eq!(item(train, "prediction")["returns"], "dataset.models.Row");
        assert_eq!(item(train, "item")["returns"], "Example");
        assert_eq!(item(train, "epochs")["returns"], "int");
    }
    for text in stubs(&job) {
        assert!(text.contains("fn init(sample: Example) -> ()"), "{text}");
        assert!(text.contains("const sample: Example"), "{text}");
        assert!(
            text.contains("fn Settings(*args: any, **kwargs: any) -> Dict<str, any>"),
            "{text}"
        );
        accepts(
            "dataset",
            &text,
            r#"
let result = api.Prediction(api.Example())
let kind: str = result.sample.label
let cfg = api.Settings(prediction: result)
"#,
        );
    }
}

#[test]
fn declarations_require_proven_origins_and_never_run_a_record_factory_or_default() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("schema.pyi"),
        r#"from typing_extensions import NamedTuple as NT, TypedDict as TD, ReadOnly as RO
from stranger import NamedTuple, TypedDict
import typing as modified
modified.NamedTuple = NamedTuple
class Foreign(NamedTuple):
    value: int
class Other(TypedDict):
    value: int
class Overwritten(modified.NamedTuple):
    value: int
class Wrong(NT):
    first: int = ...
    second: int
class Good(NT):
    value: int
    fuzzy: "str, int"
    done: bool = open("default-ran", "w")
class Config(TD):
    data: RO[str]
Keys = TD("Keys", open("factory-ran", "w"))
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("stranger.py"),
        "open('import-ran', 'w').close()",
    )
    .unwrap();
    let data = declarations(dir.path(), "schema");
    for name in ["Foreign", "Other", "Overwritten", "Wrong"] {
        let entry = item(&data["items"], name);
        for marker in ["typed_dict", "tuple_base", "named_tuple", "signature_known"] {
            assert!(entry.get(marker).is_none(), "{entry}");
        }
    }
    let good = item(&data["items"], "Good");
    assert_eq!(good["tuple_base"], "tuple[int, Any, bool]");
    assert_eq!(good["parameters"][2]["optional"], true);
    assert!(!good["signature"].to_string().contains("default-ran"));
    let keys = &item(&data["items"], "Config")["typed_dict_keys"];
    assert_eq!(item(keys, "data")["returns"], "str");
    assert_eq!(item(keys, "data")["readonly"], true);
    let dynamic = item(&data["items"], "Keys");
    assert_eq!(dynamic["typed_dict"], true);
    assert!(dynamic["typed_dict_keys"].as_array().unwrap().is_empty());
    for marker in ["import-ran", "factory-ran", "default-ran"] {
        assert!(!dir.path().join(marker).exists());
    }
    fs::write(
        dir.path().join("typing_extensions.py"),
        "open('shadow-ran', 'w').close()",
    )
    .unwrap();
    let shadowed = declarations(dir.path(), "schema");
    assert!(
        item(&shadowed["items"], "Good")
            .get("named_tuple")
            .is_none()
    );
    assert!(
        item(&shadowed["items"], "Config")
            .get("typed_dict")
            .is_none()
    );
    assert!(!dir.path().join("shadow-ran").exists());
}

#[test]
fn live_overlay_keeps_dynamic_keys_and_respects_overridden_iterators() {
    let dir = tempdir().unwrap();
    let job = package(
        dir.path(),
        "dynamic",
        r#"import typing as t
def identity(cls):
    return cls
@identity
class Wrapped(t.NamedTuple):
    value: int
class Changed(t.NamedTuple):
    item: str
Changed.__iter__ = lambda _: iter(())
class Impostor(tuple):
    __orig_bases__ = (None,)
fields = {"row-id": int}
Record = t.TypedDict("Record", fields)
"#,
    );
    let [declared, live, overlay] = inspection_modes(&job);
    assert!(
        item(&declared["items"], "Record")["typed_dict_keys"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        item(&declared["items"], "Wrapped")
            .get("named_tuple")
            .is_none()
    );
    for data in [live, overlay] {
        let wrapper = item(&data["items"], "Wrapped");
        assert_eq!(wrapper["tuple_base"], "tuple[int]");
        assert_eq!(item(&wrapper["members"], "value")["readonly"], true);
        let changed = item(&data["items"], "Changed");
        assert!(changed.get("tuple_base").is_none());
        assert_eq!(item(&changed["members"], "item")["readonly"], true);
        assert!(
            item(&data["items"], "Impostor")
                .get("named_tuple")
                .is_none()
        );
        let record = item(&data["items"], "Record");
        assert_eq!(item(&record["typed_dict_keys"], "row-id")["returns"], "int");
        assert_eq!(item(&record["members"], "get")["kind"], "function");
    }
}

#[test]
fn inherited_keys_share_the_member_budget() {
    let dir = tempdir().unwrap();
    let mut source = "from typing import TypedDict\nclass Base(TypedDict):\n".to_owned();
    for n in 0..256 {
        source.push_str(&format!("    field{n}: int\n"));
    }
    for n in 0..100 {
        source.push_str(&format!("class Child{n}(Base): pass\n"));
    }
    fs::write(dir.path().join("many.pyi"), source).unwrap();
    let data = declarations(dir.path(), "many");
    assert_eq!(data["truncated"], true);
    let count: usize = data["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|class| {
            class["typed_dict_keys"].as_array().unwrap().len()
                + class["members"].as_array().unwrap().len()
        })
        .sum();
    assert!((24_000..=24_576).contains(&count), "{count}");
}
