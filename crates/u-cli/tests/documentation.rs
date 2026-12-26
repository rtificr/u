//! Exercise the installed CLI boundary, including the child processes used by
//! doctests. All projects live in temporary directories and have no dependencies.
mod common;

use common::{cli, cli_with_env};
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::tempdir;

fn run(root: &Path, args: &[&str]) -> String {
    let output = cli(root, args);
    assert!(output.ok, "ulang {args:?}\n{}\n{}", output.out, output.err);
    output.out
}

fn reject(root: &Path, args: &[&str]) -> String {
    let output = cli_with_env(root, args, &[], &[("NO_GRAPHICS", Path::new("1"))]);
    assert!(
        !output.ok,
        "unexpected success for ulang {args:?}\n{}",
        output.out
    );
    output.err
}

fn model(root: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&run(root, args)).unwrap()
}

fn item<'a>(model: &'a Value, id: &str) -> &'a Value {
    model["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == id)
        .unwrap_or_else(|| panic!("missing documentation for {id}"))
}

fn page(path: &Path) -> Value {
    let html = fs::read_to_string(path).unwrap();
    let (_, script) = html.split_once("id=\"doc-data\"").unwrap();
    let (_, body) = script.split_once('>').unwrap();
    let (data, _) = body.split_once("</script>").unwrap();
    assert!(!data.contains('<'));
    serde_json::from_str(data).unwrap()
}

#[test]
fn new_library_examples_import_the_generated_package() {
    let temp = tempdir().unwrap();
    run(temp.path(), &["new", "--lib", "vector-tools"]);
    let root = temp.path().join("vector-tools");
    let source = fs::read_to_string(root.join("src/lib.u")).unwrap();
    assert!(source.contains("## use vector_tools.add"));
    let report = run(&root, &["doc", "--check", "--test"]);
    assert!(report.contains("1 passed"), "{report}");
    assert!(run(&root, &["test", "--doc"]).contains("1 passed"));
    reject(&root, &["test", "--doc", "--allow-unsafe-ffi"]);
    reject(&root, &["test", "--doc", "--sync"]);

    let summary = run(&root, &["doc", "vector_tools.add"]);
    assert!(summary.contains("pub fn add(") && summary.contains("use vector_tools.add"));
    let reference = model(&root, &["doc", "--json"]);
    let add = item(&reference, "vector_tools.add");
    assert_eq!(add["kind"], "function");
    assert_eq!(add["source"]["path"], "src/lib.u");
    assert_eq!(&model(&root, &["doc", "add", "--json"]), add);
    let index = root.join(".u/doc/index.html");
    assert!(!index.exists());
    run(&root.join("src"), &["doc"]);
    assert_eq!(page(&index), reference);
    run(&root, &["doc", "-o", "public api"]);
    assert_eq!(page(&root.join("public api/index.html")), reference);
}

#[test]
fn project_inventory_uses_visibility_and_decorators_without_running_the_module() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--lib", "--name", "lab"]);
    fs::write(
        root.join("src/lib.u"),
        r#"##! Measurement helpers.
# Ordinary implementation notes stay private.
fn hidden() -> int: 17

## Applies a binary operator.
##
## See [the reading](Meter.read) or the [manual](https://example.invalid/guide#measure).
## Keep `[placeholder](not_a_link)` as written.
##
## ```text
## [placeholder](not_a_link)
## ```
## @effect Computes
## @see Meter.read
@trace("β")
pub fn apply(op: fn(int, int) -> int, *, label: str = "(β)") -> int: op(2, 3)

## A label.
pub const LABEL: str = "binding initializer"

## A single measurement.
pub class Meter {
    ## Unit of the measurement.
    let unit: str = "field initializer"
    ## Reads the current unit.
    fn read() -> str: self.unit
}

## Compatibility name.
## @alias apply
pub fn combine(op: fn(int, int) -> int) -> int: apply(op)

assert(false, "documentation must never evaluate this file")
"#,
    )
    .unwrap();
    run(root, &["doc", "--check"]);
    let public = model(root, &["doc", "--json"]);
    assert_eq!(public["docs"], "Measurement helpers.");
    let apply = item(&public, "lab.apply");
    assert_eq!(apply["summary"], "Applies a binary operator.");
    assert_eq!(apply["effects"], json!(["Computes"]));
    assert_eq!(apply["related"], json!(["lab.Meter.read"]));
    assert_eq!(
        apply["signature"],
        r#"pub fn apply(op: fn(int, int) -> int, *, label: str = "(β)") -> int"#
    );
    assert_eq!(item(&public, "lab.Meter.unit")["kind"], "field");
    assert_eq!(item(&public, "lab.combine")["alias"], "lab.apply");
    let serialized = public.to_string();
    for private in [
        "lab.hidden",
        "implementation notes",
        "binding initializer",
        "field initializer",
    ] {
        assert!(!serialized.contains(private), "leaked {private}");
    }
    let all = model(root, &["doc", "--document-private-items", "--json"]);
    assert_eq!(item(&all, "lab.hidden")["summary"], "");
    assert_eq!(
        model(root, &["doc", "Array.sort", "--json"])["id"],
        "Array.sort"
    );
    reject(root, &["doc", "--path", ".", "Array.sort"]);
}

#[test]
fn exported_modules_combine_declaration_and_file_documentation_once() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--lib", "--name", "catalog"]);
    let src = root.join("src");
    fs::write(
        src.join("lib.u"),
        r#"## Operations on samples.
## @see catalog.sample.square
pub mod sample
pub mod calendar
## Shared helpers.
pub mod shared
"#,
    )
    .unwrap();
    fs::write(
        src.join("sample.u"),
        r#"##! Transform a measurement.
##! @see catalog.sample.cube
## Squares an input.
pub fn square(x: int) -> int: x * x
## Cubes an input.
pub fn cube(x: int) -> int: x * x * x
"#,
    )
    .unwrap();
    fs::write(src.join("calendar.u"), "##! Calendar lookups.\n").unwrap();
    fs::write(src.join("shared.u"), "##! Shared helpers.\n").unwrap();
    run(root, &["check", "src"]);
    run(root, &["doc", "--check"]);
    let reference = model(root, &["doc", "--json"]);
    let sample = item(&reference, "catalog.sample");
    assert_eq!(sample["summary"], "Operations on samples.");
    assert_eq!(sample["docs"], "Transform a measurement.");
    let links = sample["related"].as_array().unwrap();
    for id in ["catalog.sample.square", "catalog.sample.cube"] {
        assert!(links.iter().any(|link| link == id), "missing {id}");
        assert_eq!(item(&reference, id)["group"], "catalog.sample");
    }
    assert_eq!(
        item(&reference, "catalog.calendar")["summary"],
        "Calendar lookups."
    );
    let shared = item(&reference, "catalog.shared");
    assert_eq!(shared["summary"], "Shared helpers.");
    assert_eq!(shared["docs"], "");
}

#[test]
fn private_modules_do_not_publish_their_introduction_or_run_its_examples() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--lib", "--name", "shop"]);
    fs::write(
        root.join("src/lib.u"),
        "mod internal\n## Gets the current price.\npub fn price() -> int: internal.adjust(3)\n",
    )
    .unwrap();
    fs::write(
        root.join("src/internal.u"),
        r#"##! Internal pricing notes.
##!
##! ```u
##! assert(false, "private module example")
##! ```
## Adjusts the price.
pub fn adjust(n: int) -> int: n + 1
"#,
    )
    .unwrap();
    run(root, &["check", "src"]);
    let public = model(root, &["doc", "--no-source", "--json"]);
    assert_eq!(item(&public, "shop.price")["kind"], "function");
    let serialized = public.to_string();
    for hidden in [
        "shop.internal",
        "Internal pricing notes.",
        "private module example",
    ] {
        assert!(!serialized.contains(hidden), "leaked {hidden}");
    }
    run(root, &["doc", "--check", "--test"]);
    let private = model(root, &["doc", "--private", "--json"]);
    assert_eq!(
        item(&private, "shop.internal")["summary"],
        "Internal pricing notes."
    );
    assert_eq!(item(&private, "shop.internal.adjust")["kind"], "function");
    assert!(reject(root, &["doc", "--private", "--test"]).contains("private module example"));
}

#[test]
fn no_source_excludes_parameter_comments_but_keeps_literal_defaults() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("labels.u"),
        r##"## Labels a number.
pub fn label(
    # Internal billing notes
    value: int,
    *, prefix: str = "#item" # Private implementation detail
) -> str: prefix + str(value)
"##,
    )
    .unwrap();
    run(root, &["check", "labels.u"]);
    let data = model(
        root,
        &["doc", "--path", "labels.u", "--no-source", "--json"],
    );
    let sig = item(&data, "labels.label")["signature"].as_str().unwrap();
    assert!(
        sig.contains("value: int") && sig.contains("\"#item\""),
        "{sig}"
    );
    for comment in ["Internal billing notes", "Private implementation detail"] {
        assert!(!data.to_string().contains(comment), "leaked {comment}");
    }
}

#[test]
fn bound_enum_signatures_keep_only_applicable_parameter_markers() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("status.u"),
        r#"## Describes power.
pub enum State {
    ## The active state.
    On
    ## Gets a value.
    fn get(v: State, /, x: int) -> int: x
    ## Sums two values.
    fn sum(v: State, x: int, /, z: int) -> int: x + z
    ## Returns a constant.
    fn value(v: State, /) -> int: 1
}
assert(On.get(x: 4) == 4)
assert(On.sum(3, z: 2) == 5)
assert(On.value() == 1)
"#,
    )
    .unwrap();
    run(root, &["check", "status.u"]);
    let reference = model(root, &["doc", "--path", "status.u", "--json"]);
    for (name, params) in [
        ("get", "x: int"),
        ("sum", "x: int, /, z: int"),
        ("value", ""),
    ] {
        let method = item(&reference, &format!("status.State.{name}"));
        assert_eq!(method["signature"], format!("fn {name}({params}) -> int"));
    }
}

#[cfg(unix)]
#[test]
fn documentation_paths_do_not_follow_symlinks_in_parent_directories() {
    use std::os::unix::fs::symlink;
    let temp = tempdir().unwrap();
    let project = temp.path().join("project");
    let target = temp.path().join("target");
    run(temp.path(), &["new", "--lib", "project"]);
    run(temp.path(), &["new", "--lib", "target"]);
    symlink(&target, project.join("link")).unwrap();
    symlink(target.join("src"), project.join("src/linked")).unwrap();
    symlink(target.join("src/lib.u"), project.join("src/linked.u")).unwrap();
    let public = model(&project, &["doc", "--json"]);
    assert!(!public.to_string().contains("linked"));
    for path in ["link", "link/src", "link/src/lib.u", "src/linked.u"] {
        reject(&project, &["doc", "--path", path, "--json"]);
    }
    for output in ["link", "link/nested/api"] {
        reject(&project, &["doc", "-o", output]);
    }
    assert!(!target.join("nested").exists());
    symlink(&target, project.join(".u")).unwrap();
    reject(&project, &["doc"]);
    assert!(!target.join("doc").exists());
}

#[test]
fn html_round_trips_markup_and_omits_source_on_request() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let payload = "</script><script>demo()</script> & {{STYLE}} {{APP}} {{DATA}} \x1b[31m";
    fs::write(
        root.join("demo.u"),
        format!("## {payload}\npub fn title() -> str: \"body only\"\n"),
    )
    .unwrap();
    let reference = model(root, &["doc", "--path", "demo.u", "--json"]);
    let terminal = run(root, &["doc", "--path", "demo.u", "title"]);
    assert!(!terminal.contains('\x1b'));
    run(root, &["doc", "--path", "demo.u"]);
    let index = root.join(".u/doc/index.html");
    let html = fs::read_to_string(&index).unwrap();
    assert!(!html.contains("</script><script>demo()"));
    assert_eq!(page(&index), reference);
    assert_eq!(item(&reference, "demo.title")["summary"], payload);
    assert!(reference.to_string().contains("body only"));

    run(root, &["doc", "--path", "demo.u", "--no-source"]);
    let redacted = model(root, &["doc", "--path", "demo.u", "--json", "--no-source"]);
    assert_eq!(page(&index), redacted);
    assert_eq!(item(&redacted, "demo.title")["source"]["path"], "demo.u");
    assert!(!fs::read_to_string(index).unwrap().contains("body only"));

    fs::write(root.join("index.html"), "handwritten").unwrap();
    reject(root, &["doc", "--path", "demo.u", "-o", "."]);
    assert_eq!(
        fs::read_to_string(root.join("index.html")).unwrap(),
        "handwritten"
    );
}

#[test]
fn standalone_interface_uses_its_declared_module_and_member_signatures() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("stats.ui"),
        r#"##! Statistics from a host module.
module host.readings

## A group of readings.
class Samples {
    ## Sample count.
    const count: int
    ## Arithmetic mean.
    fn mean() -> float
}

## Reads up to limit samples.
fn read(values: [float], /, *, limit: int = ...) -> Samples
"#,
    )
    .unwrap();
    run(root, &["doc", "--path", "stats.ui", "--check"]);
    let data = model(root, &["doc", "--path", "stats.ui", "--json"]);
    assert_eq!(item(&data, "host.readings")["kind"], "module");
    assert_eq!(
        item(&data, "host.readings.Samples.count")["summary"],
        "Sample count."
    );
    assert_eq!(item(&data, "host.readings.Samples.mean")["kind"], "method");
    assert_eq!(
        item(&data, "host.readings.read")["signature"],
        "fn read(values: [float], /, *, limit: int = ...) -> Samples"
    );
    fs::write(
        root.join("stats.u"),
        "## Reads a sample.\npub fn read() -> int: 0\n",
    )
    .unwrap();
    let folder = model(root, &["doc", "--path", ".", "--json"]);
    assert_eq!(item(&folder, "stats.read")["source"]["path"], "stats.u");
    assert!(!folder.to_string().contains("host.readings"));
}

#[test]
fn short_name_collisions_require_qualification_and_duplicate_ids_are_errors() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    for name in ["left", "right"] {
        fs::write(
            root.join(format!("{name}.u")),
            "## A sample.\npub fn sample() -> int: 0\n",
        )
        .unwrap();
    }
    let error = reject(root, &["doc", "--path", ".", "sample"]);
    assert!(
        error.contains("left.sample") && error.contains("right.sample"),
        "{error}"
    );
    assert_eq!(
        model(root, &["doc", "--path", ".", "right.sample()", "--json"])["id"],
        "right.sample"
    );
    for name in ["first", "second"] {
        fs::write(
            root.join(format!("{name}.ui")),
            "module shared\nfn sample() -> int\n",
        )
        .unwrap();
    }
    let error = reject(root, &["doc", "--path", "."]);
    for text in ["shared.sample", "first.ui", "second.ui"] {
        assert!(error.contains(text), "{error}");
    }
    assert!(!root.join(".u/doc").exists());
}

#[test]
fn documentation_checks_report_bad_links_summaries_and_contracts() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("bad.u"),
        r#"# Ordinary comment.
pub fn missing() {}

## Bad cross-reference.
## @see absent
pub fn lookup() {}

## Points to a [missing page](no_such_item).
pub fn link() {}

## Old name.
## @alias missing_target
pub fn old() {}

## First spelling.
## @alias second
pub fn first() {}

## Second spelling.
## @alias first
pub fn second() {}

## Checks readiness.
pub fn is_ready() -> int: 1

## Claims a shared projection.
## @effect Deep copy
pub fn as_data() -> [int]: []

## Claims to return a view.
## @effect Shallow copy
pub fn as_tokens() -> [int]: []

## Claims to return a copy.
## @effect View
pub fn to_rows() -> [int]: []

## Implies an ordinary conversion.
## @effect Deep copy
pub fn to_labels() -> [int]: []

## Conflicting ownership.
## @effect Shallow copy, View
pub fn snapshot() -> [int]: []

## Missing closing fence.
## ```u
## assert(true)
pub fn unfinished() {}
"#,
    )
    .unwrap();
    let error = reject(root, &["doc", "--path", "bad.u", "--check"]);
    for text in [
        "bad.missing",
        "summary",
        "bad.lookup",
        "absent",
        "bad.link",
        "no_such_item",
        "bad.old",
        "missing_target",
        "cycle",
        "bad.is_ready",
        "bool",
        "bad.as_data",
        "bad.as_tokens",
        "bad.to_rows",
        "bad.to_labels",
        "bad.snapshot",
        "conflicting copy policies",
        "bad.unfinished",
        "fence",
    ] {
        assert!(error.contains(text), "missing {text} in {error}");
    }
    assert!(!root.join(".u/doc").exists());
}

#[test]
fn section_links_are_checked_against_the_destination_page() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("links.u"),
        r#"## Try [these examples](#examples).
##
## See [the other examples](links.other#examples).
##
## # Examples
## A local section.
pub fn local() {}

## Another item.
##
## # Examples
## A target on another page.
pub fn other() {}

## A [missing section](#unknown).
pub fn bad_local() {}

## A [missing section](links.other#unknown).
pub fn bad_remote() {}

## A [missing item](links.absent#examples).
pub fn bad_item() {}
"#,
    )
    .unwrap();
    run(root, &["doc", "--path", "links.u", "--check", "local"]);
    let err = reject(root, &["doc", "--path", "links.u", "--check"]);
    for name in ["links.bad_local", "links.bad_remote", "links.bad_item"] {
        assert!(err.contains(name), "missing {name} in {err}");
    }
}

#[test]
fn wide_code_fences_preserve_tags_and_malformed_u_flags_do_not_silently_skip() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("wide.u"),
        r#"## Reads an item.
## ````u
## assert(true)
## ````
## @effect Reads
## @see absent
pub fn read() {}
"#,
    )
    .unwrap();
    let read = model(root, &["doc", "--path", "wide.u", "read", "--json"]);
    assert_eq!(read["effects"], json!(["Reads"]));
    assert_eq!(read["related"], json!(["absent"]));
    assert!(reject(root, &["doc", "--path", "wide.u", "--check"]).contains("absent"));
    assert!(run(root, &["doc", "--path", "wide.u", "--test"]).contains("1 passed"));
    for flag in ["u ignore", "u,maybe", "u,ignore,no_run"] {
        fs::write(
            root.join("invalid.u"),
            format!("## Bad flag.\n## ~~~{flag}\n## assert(true)\n## ~~~\npub fn demo() {{}}\n"),
        )
        .unwrap();
        for mode in ["--check", "--test"] {
            let err = reject(root, &["doc", "--path", "invalid.u", mode]);
            assert!(err.contains("invalid.demo"), "{flag} {mode} {err}");
        }
    }
}

#[test]
fn doctests_distinguish_examples_from_checks_and_expected_errors() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("cases.u"),
        r#"## A set of independent examples.
## ```u
## assert(2 + 2 == 4)
## ```
## ~~~u,ignore
## not valid U syntax
## ~~~
## ```text
## Output only
## ```
## ```u,no_run
## assert(false)
## ```
## ```u,compile_fail
## let number: int = "text"
## ```
## ```u,should_panic
## assert(false)
## ```
pub fn examples() {}

## A failing example.
## ```u
## assert(false, "example failure")
## ```
pub fn broken() {}

## Type errors do not count as runtime failures.
## ```u,should_panic
## let number: int = "text"
## ```
pub fn wrong_phase() {}
"#,
    )
    .unwrap();
    run(root, &["doc", "--path", "cases.u", "--check"]);
    let report = run(root, &["doc", "--path", "cases.u", "--test", "examples"]);
    assert!(
        report.contains("4 passed") && report.contains("1 ignored"),
        "{report}"
    );
    let error = reject(root, &["doc", "--path", "cases.u", "--test"]);
    assert!(
        error.contains("cases.broken") && error.contains("example failure"),
        "{error}"
    );
    assert!(error.contains("cases.wrong_phase"), "{error}");
}

#[test]
fn standard_reference_exposes_call_forms_aliases_and_search_without_a_project() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(root, &["doc", "--std", "--check"]);
    let reference = model(root, &["doc", "--std", "--json"]);
    // The standard index is built from declarations. Examples live on their items.
    assert_eq!(reference["docs"], "");
    assert_eq!(item(&reference, "Array.append")["alias"], "Array.push");
    assert_eq!(item(&reference, "Option.Some")["kind"], "variant");
    assert_eq!(item(&reference, "python.import_module")["kind"], "function");
    let sort = item(&reference, "Array.sort");
    let sig = sort["signature"].as_str().unwrap();
    assert!(sig.contains("key:") && sig.contains("reverse:"), "{sig}");
    assert_eq!(sort["effects"], json!(["Mutates"]));
    assert_eq!(model(root, &["doc", "int", "--json"])["kind"], "class");
    assert_eq!(
        model(root, &["doc", "int()", "--json"])["id"],
        "prelude.int"
    );
    for (method, effect) in [
        ("Array.as_reversed", "View"),
        ("Array.as_sorted", "View"),
        ("Dict.as_items", "View"),
        ("Dict.as_values", "View"),
        ("Array.to_reversed", "Shallow copy"),
        ("Array.to_sorted", "Shallow copy"),
        ("Dict.to_items", "Shallow copy"),
        ("Dict.to_values", "Shallow copy"),
        ("Dict.to_keys", "Shallow copy"),
        ("Array.deep_copy", "Deep copy"),
        ("Dict.deep_copy", "Deep copy"),
    ] {
        assert_eq!(
            item(&reference, method)["effects"],
            json!([effect]),
            "{method}"
        );
    }
    let found = model(root, &["doc", "--std", "--search", "DEEP copy", "--json"]);
    assert!(
        found
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == "Array.deep_copy")
    );
    let report = run(root, &["doc", "--std", "Array.sort", "--test"]);
    assert!(report.contains("1 passed"), "{report}");
    reject(root, &["doc", "--std", "--json", "--check"]);
    assert!(!root.join(".u").exists());
}

#[test]
fn workspace_selectors_keep_output_in_each_member() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--workspace"]);
    for name in ["alpha", "beta"] {
        run(root, &["new", "--lib", &format!("packages/{name}")]);
    }
    let selected = model(root, &["doc", "-p", "alpha", "add", "--json"]);
    assert_eq!(selected["id"], "alpha.add");
    let manifest = model(
        root,
        &["doc", "--manifest-path", "packages/beta/u.toml", "--json"],
    );
    assert_eq!(manifest["name"], "beta");
    let all = model(root, &["--workspace", "doc", "--json"]);
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert_eq!(item(&all[0], "alpha.add"), &selected);
    assert_eq!(all[1], manifest);
    assert_eq!(model(root, &["doc", "--workspace", "--json"]), all);
    run(root, &["--workspace", "doc", "--check"]);
    reject(root, &["doc", "--workspace", "-o", "shared"]);
    run(root, &["doc", "--workspace"]);
    for name in ["alpha", "beta"] {
        let index = root.join(format!("packages/{name}/.u/doc/index.html"));
        assert_eq!(page(&index)["name"], name);
    }
    assert!(!root.join(".u").exists());
}

#[test]
fn project_links_to_library_keep_independent_lookup_and_test_scopes() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let project = r#"##! Sort scores with the [built-in order](Array.sort#examples).

## Return one score.
## @see prelude.sorted
pub fn sorted() -> int: 1

## See [the local call](sorted) and [string conversion](str()#examples).
##
## ```u
## assert(true)
## ```
## @see sorted, Array.sort, str(), Some, Ok, python, prelude.map
pub fn score() -> int: sorted()
"#;
    fs::write(root.join("scores.u"), project).unwrap();
    let out = run(root, &["doc", "--path", "scores.u", "--check", "--test"]);
    assert!(
        out.contains("3 items") && out.contains("1 passed, 0 ignored"),
        "{out}"
    );
    let reference = model(
        root,
        &["doc", "--path", "scores.u", "--json", "--no-source"],
    );
    assert_eq!(reference["items"].as_array().unwrap().len(), 3);
    assert_eq!(reference["overview"], "scores");
    assert_eq!(
        item(&reference, "scores.sorted")["related"],
        json!(["prelude.sorted"])
    );
    assert_eq!(
        item(&reference, "scores.score")["related"],
        json!([
            "scores.sorted",
            "Array.sort",
            "prelude.str",
            "Option.Some",
            "Result.Ok",
            "python",
            "map"
        ])
    );
    assert_eq!(
        model(
            root,
            &[
                "doc",
                "--path",
                "scores.u",
                "--search",
                "Array.sort",
                "--json"
            ]
        ),
        json!([item(&reference, "scores")])
    );
    run(root, &["doc", "--path", "scores.u", "--no-source"]);
    let index = root.join(".u/doc/index.html");
    assert_eq!(page(&index), reference);
    let html = fs::read_to_string(index).unwrap();
    let (_, rest) = html.split_once("id=\"std-data\"").unwrap();
    let data = rest
        .split_once('>')
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0;
    let library: Value = serde_json::from_str(data).unwrap();
    assert_eq!(item(&library, "Array.sort")["source"]["code"], "");
    assert_eq!(item(&library, "sorted")["kind"], "function");

    fs::write(
        root.join("scores.u"),
        project.replace("str()#examples", "str()#missing"),
    )
    .unwrap();
    let message = reject(root, &["doc", "--path", "scores.u", "--check"]);
    assert!(message.contains("str()#missing"), "{message}");
    fs::write(root.join("scores.u"), "## Replacement array.\npub class Array {}\n## Missing method.\n## @see Array.sort\npub fn show() {}\n").unwrap();
    let message = reject(root, &["doc", "--path", "scores.u", "--check"]);
    assert!(
        message.contains("unresolved documentation link") && message.contains("Array.sort"),
        "{message}"
    );
}

#[test]
fn standalone_python_docs_keep_links_to_the_native_iterator_functions() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("python.ui"),
        include_str!("../../../stdlib/python/python.ui"),
    )
    .unwrap();
    run(root, &["doc", "--path", "python.ui", "--check"]);
    let local = model(root, &["doc", "--path", "python.ui", "--json"]);
    let builtin = model(root, &["doc", "--std", "--json"]);
    for name in ["iter", "next"] {
        let id = format!("python.{name}");
        let links = item(&local, &id)["related"].as_array().unwrap();
        assert!(links.contains(&json!(format!("prelude.{name}"))));
        assert!(!links.contains(&json!(id)));
        assert!(
            item(&builtin, &id)["related"]
                .as_array()
                .unwrap()
                .contains(&json!(name))
        );
    }
}
