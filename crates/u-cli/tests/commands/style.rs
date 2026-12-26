use crate::common::{cli, cli_with_stdin};
use serde_json::Value;
use std::fs;
use tempfile::tempdir;

#[test]
fn naming_style_is_opt_in_and_default_execution_is_unchanged() {
    let root = tempdir().unwrap();
    let file = "main.u";
    let source = "fn add_one(old_value: int) -> int: old_value + 1\nprint(add_one(4))\n";
    fs::write(root.path().join(file), source).unwrap();
    let checked = cli(root.path(), &["check", "--json", file]);
    assert!(checked.ok && checked.out.trim() == "[]", "{}", checked.err);
    let run = cli(root.path(), &["run", file]);
    assert!(run.ok && run.out == "5\n", "{}", run.err);
    let style = cli(root.path(), &["check", "--style", file]);
    assert!(!style.ok);
    assert!(
        style.err.contains("addOne") && style.err.contains("oldValue"),
        "{}",
        style.err
    );
    assert!(style.err.contains("check failed with 2 error(s)"));
    assert_eq!(fs::read_to_string(root.path().join(file)).unwrap(), source);
}

fn expect_names(source: &str, names: &[(&str, &str)]) {
    let root = tempdir().unwrap();
    let output = cli(root.path(), &["check", "--style", "--json", "-c", source]);
    assert!(
        !output.ok && output.err.is_empty(),
        "{}\n{}",
        output.err,
        output.out
    );
    let reports: Vec<Value> = serde_json::from_str(&output.out).unwrap();
    assert_eq!(reports.len(), names.len(), "{}", output.out);
    for (report, (original, suggestion)) in reports.iter().zip(names) {
        let start = report["start"].as_u64().unwrap() as usize;
        let end = report["end"].as_u64().unwrap() as usize;
        assert_eq!(&source[start..end], *original, "{report}");
        assert_eq!(report["severity"], "error");
        let message = report["message"].as_str().unwrap();
        assert!(message.contains(&format!("`{suggestion}`")), "{message}");
    }
}

#[test]
fn migration_suggestions_only_follow_checked_standard_members() {
    expect_names(
        r#"use python as bridge
let names = ["Alice", "Bob"]
names.append("Chen")
let found = names.get_option(0).unwrap_or("")
let small = (found.lower)()
let read = Array::is_empty
let formatValue = bridge.get_raw
let pieces = small.split(maxsplit: 1)
let present = any_of([true])
fn dynamic(obj: any) { obj.lower(); obj.get_option(0) }
class Local { fn lower() -> int: 3 }
let keep = Local().lower()
"#,
        &[
            ("append", "push"),
            ("get_option", "getOption"),
            ("unwrap_or", "unwrapOr"),
            ("lower", "toLowercase"),
            ("is_empty", "isEmpty"),
            ("get_raw", "getRaw"),
            ("maxsplit", "maxSplit"),
            ("any_of", "anyOf"),
        ],
    );
}

#[test]
fn local_homonyms_keep_their_own_member_and_function_names() {
    let root = tempdir().unwrap();
    fs::write(
        root.path().join("python.ui"),
        "module python\nfn get_raw(item: str) -> str\n",
    )
    .unwrap();
    let source = r#"use python as local
## @alias allNames
fn any_of(flags: [bool]) -> int: 3
class Option {
    ## @alias unfold
    fn unwrap_or(value: str) -> str: value
}
let n = any_of([true])
let item = Option().unwrap_or("X")
let data = local.get_raw("sample")
"#;
    fs::write(root.path().join("sample.u"), source).unwrap();
    let output = cli(root.path(), &["check", "--style", "--json", "sample.u"]);
    assert!(
        output.ok && output.out.trim() == "[]",
        "{}\n{}",
        output.err,
        output.out
    );
}

#[test]
fn declarations_methods_interfaces_and_variant_payloads_point_at_exact_names() {
    expect_names(
        r#"## A header mentioning get_count and raw_input.
interface read_ops {
    fn get_count(raw_input: int) -> int
}
enum job_event {
    queued_item { user_name: str }
    Done
}
class batch_row {
    let field_value = 0
    fn read_value(source_id: int) -> int: source_id
}
impl fn(batch_id: int) -> int for batch_row {
    batch_id
}
fn* load_rows(row_count: int) -> Iterator<int> {
    yield row_count
}
"#,
        &[
            ("read_ops", "ReadOps"),
            ("get_count", "getCount"),
            ("raw_input", "rawInput"),
            ("job_event", "JobEvent"),
            ("queued_item", "QueuedItem"),
            ("user_name", "userName"),
            ("batch_row", "BatchRow"),
            ("field_value", "fieldValue"),
            ("read_value", "readValue"),
            ("source_id", "sourceId"),
            ("batch_id", "batchId"),
            ("load_rows", "loadRows"),
            ("row_count", "rowCount"),
        ],
    );
}

#[test]
fn nested_bindings_appear_once_at_the_declaration() {
    expect_names(
        r#"use contextlib
fn sample() {
    let left_value, right_value = (1, 2)
    let add = |new_item: int| new_item + 1
    let head_value, ...tail_values = [1, 2, 3]
    let tokens = [part_id for part_id in range(3)]
    for item_id in tokens {
        let row_size = add(item_id)
    }
    let size = match Some(1) {
        Some(inner_value): inner_value
        None: 0
    }
    try { raise("bad") } except as error_text { print(error_text) }
    with contextlib.nullcontext(1) as row_handle { print(row_handle) }
}
"#,
        &[
            ("left_value", "leftValue"),
            ("right_value", "rightValue"),
            ("new_item", "newItem"),
            ("head_value", "headValue"),
            ("tail_values", "tailValues"),
            ("part_id", "partId"),
            ("item_id", "itemId"),
            ("row_size", "rowSize"),
            ("inner_value", "innerValue"),
            ("error_text", "errorText"),
            ("row_handle", "rowHandle"),
        ],
    );
}

#[test]
fn defaults_decorators_variadics_and_acronyms_offer_valid_suggestions() {
    expect_names(
        r#"fn outer(value: int) -> int: value
fn decorator(marker: any) -> any: outer
@decorator(|foo_bar: int| foo_bar)
fn last(x: int) -> int: x
fn total(first_val: int, /, *row_vals: int, input_scale: int = 1, **kwargs_map: int) -> int: first_val * input_scale
fn URLValue() {}
fn FastAPI() {}
fn Fn() {}
class model_id {}
let HTTP_CODE = 1
"#,
        &[
            ("foo_bar", "fooBar"),
            ("first_val", "firstVal"),
            ("row_vals", "rowVals"),
            ("input_scale", "inputScale"),
            ("kwargs_map", "kwargsMap"),
            ("URLValue", "urlValue"),
            ("FastAPI", "fastAPI"),
            ("Fn", "fnValue"),
            ("model_id", "ModelId"),
            ("HTTP_CODE", "httpCode"),
        ],
    );
}

#[test]
fn private_migration_protocol_host_names_and_class_factories_are_preserved() {
    let root = tempdir().unwrap();
    fs::write(
        root.path().join("fake_pkg.ui"),
        "module fake_pkg\nfn remote_func(input_value: int) -> any\n",
    )
    .unwrap();
    fs::write(
        root.path().join("main.u"),
        r#"use dataclasses
use python
use fake_pkg as pkg_alias
extern c "foreign_lib" { fn read_item(data_id: int) -> int as "read_item" }
class Batch {
    fn __getitem__(raw_key: int) -> int: raw_key
    fn read() -> int: 5
}
let _private_item = 0
let Alias = Batch
let Vector = python.subclass("Vector", Batch, {})
let Record = dataclasses.make_dataclass("Record", [("a", 1)])
fn getNew(rawKey: int) -> int: rawKey
## @alias getNew
fn get_old(raw_key: int) -> int: getNew(raw_key)
for _ in range(2) { print(1) }
let call = pkg_alias.remote_func(input_value: 3)
let item = call.native_field
let value = get_old(raw_key: 2)
"#,
    )
    .unwrap();
    let result = cli(root.path(), &["check", "--style", "--json", "."]);
    assert!(
        result.ok && result.out.trim() == "[]",
        "{}\n{}",
        result.out,
        result.err
    );
}

#[test]
fn short_uses_utf16_and_json_uses_utf8_from_the_same_unsaved_overlay() {
    let temp = tempdir().unwrap();
    let source = "let title = \"π🦊\"; let URL_status = title\n";
    let prefix = source.split_once("URL_status").unwrap().0;
    let file = temp.path().join("edit.u");
    fs::write(&file, "let saved = 2\n").unwrap();
    let check = |format| {
        cli_with_stdin(
            temp.path(),
            &[
                "check",
                "--style",
                format,
                "--stdin-filename",
                "edit.u",
                "-",
            ],
            source.as_bytes(),
        )
    };
    let json = check("--json");
    assert!(!json.ok && json.err.is_empty(), "{}", json.err);
    let reports: Vec<Value> = serde_json::from_str(&json.out).unwrap();
    assert_eq!(reports.len(), 1, "{}", json.out);
    assert_eq!(reports[0]["start"], prefix.len());
    assert_eq!(reports[0]["end"], prefix.len() + "URL_status".len());
    assert!(
        reports[0]["message"]
            .as_str()
            .unwrap()
            .contains("urlStatus")
    );
    let short = check("--short");
    assert!(!short.ok && short.out.is_empty());
    let at = format!("edit.u:1:{}: error: ", prefix.encode_utf16().count() + 1);
    assert!(
        short.err.contains(&at) && short.err.contains("urlStatus"),
        "{}",
        short.err
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "let saved = 2\n");
}

#[test]
fn style_and_type_diagnostics_are_reported_together() {
    let temp = tempdir().unwrap();
    let output = cli(
        temp.path(),
        &[
            "check",
            "--style",
            "--json",
            "-c",
            "let bad_name: int = \"bad\"",
        ],
    );
    let diagnostics: Vec<Value> = serde_json::from_str(&output.out).unwrap();
    assert!(!output.ok && diagnostics.len() == 2, "{}", output.out);
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap()
            .contains("lowerCamelCase")
    );
    assert!(diagnostics[1]["message"].as_str().unwrap().contains("int"));
}
