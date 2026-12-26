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
    ## Creates the active state from a switch.
    fn fromFlag(enabled: bool = true) -> State: On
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
    let factory = item(&reference, "status.State.fromFlag");
    assert_eq!(factory["kind"], "function");
    assert_eq!(
        factory["signature"],
        "fn fromFlag(enabled: bool = true) -> State"
    );
    assert_eq!(
        factory["qualifiedSignatures"],
        json!(["State::fromFlag(enabled: bool = true) -> State"])
    );
    assert_eq!(
        item(&reference, "status.State.sum")["qualifiedSignatures"],
        json!(["State::sum(v: State, x: int, /, z: int) -> int"])
    );
}

#[test]
fn constructors_keep_parameter_modes_and_return_the_instance() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("units.u"),
        r#"pub class Scale<T> {
    fn init(
        value: T,
        /,
        format: fn(int) -> str,
        *,
        # implementation note
        label: str = "x  y",
    ) -> () {}
}
pub class Meter {
    fn init(size: int = 3) {}
}
pub class Precise: Meter {}
pub class Empty {}
fn display(n: int) -> str: str(n)
let sample = Scale(2, display, label: "units")
let second = Precise(size: 5)
let zero = Empty()
"#,
    )
    .unwrap();
    run(root, &["check", "units.u"]);
    run(root, &["run", "--no-sync", "units.u"]);
    let data = model(root, &["doc", "--path", "units.u", "--json", "--no-source"]);
    let scale = item(&data, "units.Scale");
    let call = r#"Scale(value: T, /, format: fn(int) -> str, *, label: str = "x  y") -> Scale<T>"#;
    assert_eq!(scale["signature"], "pub class Scale<T>");
    assert_eq!(scale["constructorSignature"], call);
    assert!(scale.get("overloads").is_none());
    assert!(!data.to_string().contains("implementation note"));
    assert_eq!(
        item(&data, "units.Precise")["constructorSignature"],
        "Precise(size: int = 3) -> Precise"
    );
    assert_eq!(
        item(&data, "units.Empty")["constructorSignature"],
        "Empty() -> Empty"
    );
    let init = item(&data, "units.Scale.init");
    assert!(init["signature"].as_str().unwrap().ends_with(" -> ()"));
    assert!(init.get("constructorSignature").is_none());
    for args in [
        &["doc", "--path", "units.u", "Scale()"][..],
        &["doc", "--path", "units.u", "--search", "Scale(value:"],
    ] {
        let out = run(root, args);
        assert!(out.contains(call), "{out}");
    }
    fs::write(
        root.join("partial.u"),
        "use missing.Base\npub class Local: Base {}\n",
    )
    .unwrap();
    let partial = model(root, &["doc", "--path", "partial.u", "--json"]);
    assert!(
        item(&partial, "partial.Local")
            .get("constructorSignature")
            .is_none()
    );
}

#[test]
fn qualified_variant_forms_distinguish_values_and_payload_constructors() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("replies.u"),
        r#"pub enum Reply<T>: int {
    0: Empty
    1: Pair(T, (int, str))
    2: Value {
        code: int
        message: str
    }
    3: Ready()
    4: Tagged {}
}
let empty: Reply<int> = Reply::Empty
let pair: Reply<int> = Reply::Pair(2, (1, "file"))
let value: Reply<int> = Reply::Value(message: "ok", code: 200)
let ready: Reply<int> = Reply::Ready()
let tag: Reply<int> = Reply::Tagged()
"#,
    )
    .unwrap();
    run(root, &["check", "replies.u"]);
    run(root, &["run", "--no-sync", "replies.u"]);
    let data = model(root, &["doc", "--path", "replies.u", "--json"]);
    let page = run(root, &["doc", "--path", "replies.u", "Reply"]);
    for (name, form) in [
        ("Empty", "Reply::Empty: Reply<T>"),
        ("Pair", "Reply::Pair(T, (int, str), /) -> Reply<T>"),
        (
            "Value",
            "Reply::Value(*, code: int, message: str) -> Reply<T>",
        ),
        ("Ready", "Reply::Ready() -> Reply<T>"),
        ("Tagged", "Reply::Tagged() -> Reply<T>"),
    ] {
        let entry = item(&data, &format!("replies.Reply.{name}"));
        assert_eq!(entry["qualifiedSignatures"], json!([form]));
        assert!(page.contains(form), "{page}");
        assert!(entry.get("constructorSignature").is_none());
    }
    assert_eq!(
        item(&data, "replies.Reply.Value")["signature"],
        "2: Value { code: int, message: str }"
    );
    let out = run(root, &["doc", "--path", "replies.u", "Reply::Value()"]);
    assert!(
        out.contains("Reply::Value(*, code: int, message: str) -> Reply<T>"),
        "{out}"
    );
    reject(root, &["doc", "--path", "replies.u", "Reply::Empty()"]);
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

## A container with an explicit initializer.
class Bucket<T> {
    ## Stores the supplied value.
    fn init(value: T, /, *, strict: bool = ...) -> ()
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
    let mean = item(&data, "host.readings.Samples.mean");
    assert_eq!(mean["signature"], "fn mean() -> float");
    assert!(mean.get("qualifiedSignatures").is_none());
    assert_eq!(
        item(&data, "host.readings.Bucket")["constructorSignature"],
        "Bucket(value: T, /, *, strict: bool = ...) -> Bucket<T>"
    );
    assert!(
        item(&data, "host.readings.Bucket.init")
            .get("qualifiedSignatures")
            .is_none()
    );
    assert!(
        item(&data, "host.readings.Samples")
            .get("constructorSignature")
            .is_none()
    );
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
pub fn isReady() -> int: 1

## Claims a shared projection.
## @effect Deep copy
pub fn asData() -> [int]: []

## Claims to return a view.
## @effect Shallow copy
pub fn asTokens() -> [int]: []

## Claims to return a copy.
## @effect View
pub fn toRows() -> [int]: []

## Implies an ordinary conversion.
## @effect Deep copy
pub fn toLabels() -> [int]: []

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
        "bad.isReady",
        "bool",
        "bad.asData",
        "bad.asTokens",
        "bad.toRows",
        "bad.toLabels",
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
pub fn badLocal() {}

## A [missing section](links.other#unknown).
pub fn badRemote() {}

## A [missing item](links.absent#examples).
pub fn badItem() {}
"#,
    )
    .unwrap();
    run(root, &["doc", "--path", "links.u", "--check", "local"]);
    let err = reject(root, &["doc", "--path", "links.u", "--check"]);
    for name in ["links.badLocal", "links.badRemote", "links.badItem"] {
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
pub fn wrongPhase() {}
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
    assert!(error.contains("cases.wrongPhase"), "{error}");
}

#[test]
fn iterable_chain_signatures_follow_overloads_and_member_precedence() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let data = model(root, &["doc", "--std", "--json", "--no-source"]);
    let names = |owner| item(&data, owner)["chainedFunctions"].as_array().unwrap();
    let functions = names("Iterator");
    assert!(functions.contains(&json!("iter")));
    assert!(!functions.contains(&json!("next")));
    assert!(!names("Iterable").contains(&json!("iter")));
    for name in [
        "map", "filter", "collect", "zip", "sorted", "min", "sum", "anyOf",
    ] {
        assert!(functions.contains(&json!(name)), "{name}");
    }
    let map = item(&data, "map")["chainSignatures"].as_array().unwrap();
    assert_eq!(map.len(), 3);
    let paired = "left.map(function: fn(A, B) -> U, right: Iterable<B>, /, *, strict: bool = false) -> Iterator<U>";
    assert_eq!(
        map[1],
        json!({"receiver":"left: Iterable<A>", "signature":paired})
    );
    let chain = |id, index: usize| {
        item(&data, id)["chainSignatures"][index]["signature"]
            .as_str()
            .unwrap()
    };
    assert_eq!(chain("collect", 0), "items.collect() -> [T]");
    assert_eq!(
        chain("zip", 2),
        "items.zip(*iterables: Iterable<any>, strict: bool = false) -> Iterator<any>"
    );
    assert_eq!(chain("sum", 3), "items.sum(start: float) -> float");
    assert_eq!(
        chain("filter", 1),
        "items.filter(predicate: (), /) -> Iterator<T>"
    );
    assert!(item(&data, "next").get("chainSignatures").is_none());
    assert_eq!(
        item(&data, "min")["chainSignatures"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let out = run(root, &["doc", "--std", "Iterator"]);
    assert!(
        out.contains("Chained calls") && out.contains(paired),
        "{out}"
    );
    for query in [
        "left.map",
        ".map(",
        paired,
        &format!("left: Iterable<A>\n{paired}"),
    ] {
        let out = run(root, &["doc", "--std", "--search", query]);
        assert!(out.starts_with("map  ") && out.contains(paired), "{out}");
    }
    let out = run(root, &["doc", "--std", "--search", "prelude.map"]);
    assert!(
        out.starts_with("map  ") && out.contains("fn map<T, U>"),
        "{out}"
    );
    let paired_only = run(root, &["doc", "--std", "--search", "left.map"]);
    assert!(!paired_only.contains("items.map("), "{paired_only}");
    let exact_sum = run(root, &["doc", "--std", "--search", chain("sum", 0)]);
    assert!(!exact_sum.contains("-> int | float"), "{exact_sum}");
    run(
        root,
        &[
            "run",
            "--no-sync",
            "-c",
            r#"let left = [1, 2].iter()
let sums = left.map(|a, b| a + b, [3, 4], strict: true)
assert(sums.filter(|x| x > 4).collect() == [6])
assert(range(3).sum(start: 0.5) == 3.5)
assert([true, false].iter().anyOf())"#,
        ],
    );
}

#[test]
fn search_prioritizes_paths_and_pasted_signatures_and_filters_calls() {
    let temp = tempdir().unwrap();
    let search = |q| model(temp.path(), &["doc", "--std", "--search", q, "--json"]);
    for (query, first) in [
        ("prelude.map", "map"),
        ("prelude.len()", "len"),
        ("int", "int"),
        ("int()", "prelude.int"),
        ("Array::isEmpty()", "Array.isEmpty"),
        ("Option::Some()", "Option.Some"),
        ("fn div(other: int, /) -> int", "int.div"),
        ("fn isSome() -> bool", "Option.isSome"),
        (
            "fn int(value: str, /, base: int = 10) -> int",
            "prelude.int",
        ),
    ] {
        assert_eq!(search(query)[0]["id"], first, "{query}");
    }
    assert!(
        search("PRELUDE.ma")
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "map")
    );
    assert_eq!(search("Option::None()"), json!([]));
}

#[test]
fn standard_reference_exposes_call_forms_aliases_and_search_without_a_project() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(root, &["doc", "--std", "--check"]);
    let reference = model(root, &["doc", "--std", "--json"]);
    // The standard index is built from declarations. Examples live on their items.
    assert_eq!(reference["docs"], "");
    assert!(
        item(&reference, "Array.push")["alternateNames"]
            .as_array()
            .unwrap()
            .contains(&json!("Array.append"))
    );
    assert!(
        reference["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("alias").is_none() && !row["name"].as_str().unwrap().contains('_'))
    );
    assert_eq!(item(&reference, "Option.Some")["kind"], "variant");
    assert!(run(root, &["doc", "--std", "Option.Some"]).starts_with("Option::Some  ·  variant\n"));
    let push = run(root, &["doc", "--std", "Array::push"]);
    assert!(push.starts_with("Array::push  ·  method\n") && push.contains("Array::extend"));
    assert!(run(root, &["doc", "--std", "--search", "Array::push"]).starts_with("Array::push  "));
    assert_eq!(
        item(&reference, "Option.Some")["qualifiedSignatures"],
        json!(["Option::Some(T, /) -> Option<T>"])
    );
    assert_eq!(
        item(&reference, "Option.None")["qualifiedSignatures"],
        json!(["Option::None: Option<T>"])
    );
    assert!(
        item(&reference, "Array")
            .get("constructorSignature")
            .is_none()
    );
    for (name, hint) in [
        ("Array::push", "Pass &value as self to change the original."),
        (
            "Dict::asValues",
            "Pass &value as self for a view of the original.",
        ),
    ] {
        let out = run(root, &["doc", "--std", name]);
        assert!(out.contains(hint), "{out}");
    }
    assert!(!run(root, &["doc", "--std", "Array::toReversed"]).contains("Pass &value"));
    assert_eq!(item(&reference, "python.importModule")["kind"], "function");
    let sort = item(&reference, "Array.sort");
    assert_eq!(sort["intrinsic"], true);
    assert_eq!(sort["source"]["code"], "fn sort() -> ()");
    let sig = sort["signature"].as_str().unwrap();
    assert!(sig.contains("key:") && sig.contains("reverse:"), "{sig}");
    assert_eq!(sort["effects"], json!(["Mutates"]));
    assert_eq!(
        item(&reference, "Array.push")["qualifiedSignatures"],
        json!(["Array::push(self: Array<T>, value: T, /) -> ()"])
    );
    assert_eq!(
        item(&reference, "Array.isSorted")["signature"],
        "fn isSorted(*, key: fn(T) -> any = ..., reverse: bool = false) -> bool"
    );
    assert_eq!(
        item(&reference, "Dict.get")["overloads"],
        json!(["fn get<F>(key: K, fallback: F, /) -> V | F"])
    );
    assert_eq!(
        item(&reference, "range")["signature"],
        "fn range(end: int, *, step: int = 1) -> Iterator<int>"
    );
    assert_eq!(
        item(&reference, "range")["overloads"],
        json!(["fn range(start: int, end: int, step: int = 1) -> Iterator<int>"])
    );
    assert_eq!(
        item(&reference, "python.callRaw")["signature"],
        "fn callRaw(function: any, /, *args: any, **kwargs: any) -> any"
    );
    for name in ["iter", "next", "zip", "sum", "map", "min", "max", "filter"] {
        let row = item(&reference, name);
        assert!(
            row["overloads"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s.as_str().unwrap().starts_with(&format!("fn {name}")))
        );
        assert!(!row["signature"].as_str().unwrap().contains('\n'));
    }
    for (alias, canonical) in [
        ("Array.append", "Array.push"),
        ("Array::get_option()", "Array.getOption"),
        ("Dict.get_or", "Dict.getOr"),
        ("python.import_module", "python.importModule"),
        ("python.Ellipsis", "python.ellipsis"),
        ("any_of", "anyOf"),
        ("prelude.anyOf", "anyOf"),
    ] {
        assert_eq!(
            model(root, &["doc", "--std", alias, "--json"])["id"],
            canonical
        );
    }
    let found = model(
        root,
        &["doc", "--std", "--search", "Array::get_option", "--json"],
    );
    assert_eq!(found[0]["id"], "Array.getOption");
    let output = run(root, &["doc", "--std", "Array::getOption"]);
    assert!(
        output.contains("Array::getOption(self: Array<T>, index: int, /) -> Option<T>"),
        "{output}"
    );
    let found = run(root, &["doc", "--std", "--search", "sentinel:"]);
    assert!(
        found.contains("fn iter<T>(read: fn() -> T, sentinel: any, /) -> Iterator<T>"),
        "{found}"
    );
    assert_eq!(model(root, &["doc", "int", "--json"])["kind"], "class");
    assert_eq!(
        model(root, &["doc", "int()", "--json"])["id"],
        "prelude.int"
    );
    for (method, effect) in [
        ("Array.asReversed", "View"),
        ("Array.asSorted", "View"),
        ("Dict.asItems", "View"),
        ("Dict.asValues", "View"),
        ("Array.toReversed", "Shallow copy"),
        ("Array.toSorted", "Shallow copy"),
        ("Dict.toItems", "Shallow copy"),
        ("Dict.toValues", "Shallow copy"),
        ("Dict.toKeys", "Shallow copy"),
        ("Array.deepCopy", "Deep copy"),
        ("Dict.deepCopy", "Deep copy"),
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
            .any(|i| i["id"] == "Array.deepCopy")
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

#[test]
fn class_fields_implementations_generics_and_qualified_calls_share_one_model() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("weights.u"),
        r#"##! See [the field](Scale#field.amount), [the method](Scale::apply),
## [the example](Scale#method.apply.examples), [the protocol](Scaling#implementations)
## and [a standard member](Array#method.getOption).

## Default factors.
pub let factors = [2, 3]

## Weights by name.
pub let weightsByName = {"sample": [2, 3]}

## Constant suffix.
pub const SUFFIX = "private initializer"

## Scales an input.
pub interface Scaling<T> {
    ## Produces a transformed input.
    fn apply(value: T) -> T
}

## Holds a scaling factor.
pub class Scale {
    ## The current factor.
    let amount = 3

    ## Returns a supplied value.
    fn keep<T>(value: T, /, *, note: str = "a  b") -> T: value

    ## Invokes a callback.
    fn show(format: fn(int) -> str, /) -> str: format(self.amount)

    ## Chooses a separator.
    fn separator(value: str = ", /") -> str: value
}

impl Scaling<int> for Scale {
    ## Multiplies the value.
    ##
    ## # Examples
    ## An input of 2 gives 6.
    fn apply(value: int) -> int: self.amount * value
}

impl fn(value: int, *, offset: int = 1) -> int for Scale {
    self.amount * value + offset
}

## One payload.
pub enum Event<T> {
    ## Carries the original reading.
    Sample(T)
    ## Carries named fields.
    Tagged {
        label: str
        payload: T
    }
    ## Finishes the stream.
    End
}

## Produces two identical results.
pub fn* pair<T>(value: T) -> Iterator<T> { yield value; yield value }
"#,
    )
    .unwrap();
    run(root, &["doc", "--path", "weights.u", "--check"]);
    let data = model(
        root,
        &["doc", "--path", "weights.u", "--json", "--no-source"],
    );
    for (name, declaration) in [
        ("weights.factors", "pub let factors: [int]"),
        (
            "weights.weightsByName",
            "pub let weightsByName: Dict<str, [int]>",
        ),
        ("weights.SUFFIX", "pub const SUFFIX: str"),
        ("weights.Scale.amount", "let amount: int"),
    ] {
        let row = item(&data, name);
        assert_eq!(row["signature"], declaration);
        assert_eq!(row["inferred"], true);
    }
    assert!(!data.to_string().contains("private initializer"));
    assert_eq!(
        item(&data, "weights.pair")["signature"],
        "pub fn* pair<T>(value: T) -> Iterator<T>"
    );
    assert_eq!(
        item(&data, "weights.Event.Sample")["signature"],
        "Sample(T)"
    );
    assert_eq!(
        item(&data, "weights.Event.Tagged")["signature"],
        "Tagged { label: str, payload: T }"
    );
    let method = item(&data, "weights.Scale.keep");
    assert_eq!(
        method["signature"],
        r#"fn keep<T>(value: T, /, *, note: str = "a  b") -> T"#
    );
    assert_eq!(
        method["qualifiedSignatures"],
        json!([r#"Scale::keep<T>(self: Scale, value: T, /, *, note: str = "a  b") -> T"#])
    );
    assert_eq!(
        item(&data, "weights.Scale.show")["qualifiedSignatures"],
        json!(["Scale::show(self: Scale, format: fn(int) -> str, /) -> str"])
    );
    assert_eq!(
        item(&data, "weights.Scale.separator")["qualifiedSignatures"],
        json!([r#"Scale::separator(self: Scale, /, value: str = ", /") -> str"#])
    );
    let implementation =
        json!({"signature": "impl Scaling<int> for Scale", "methods": ["weights.Scale.apply"]});
    assert_eq!(
        item(&data, "weights.Scaling")["implementations"],
        json!([implementation])
    );
    let scale = item(&data, "weights.Scale");
    assert_eq!(scale["implementations"][0], implementation);
    assert_eq!(
        scale["implementations"][1]["signature"],
        "impl fn(value: int, *, offset: int = 1) -> int for Scale"
    );
    let out = run(root, &["doc", "--path", "weights.u", "Scale"]);
    for expected in [
        "let amount: int",
        "fn apply(value: int) -> int",
        "impl Scaling<int> for Scale",
        "impl fn(value: int, *, offset: int = 1) -> int for Scale",
    ] {
        assert!(out.contains(expected), "missing {expected} in {out}");
    }
    let out = run(
        root,
        &["doc", "--path", "weights.u", "weights.Scale::apply"],
    );
    assert!(
        out.contains("Scale::apply(self: Scale, /, value: int) -> int"),
        "{out}"
    );
}

#[test]
fn missing_imports_do_not_block_local_inference_or_rename_user_identifiers() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("partial.u"),
        r#"use missing
## A field in an unavailable module.
pub let external = missing.member
## A local default.
pub let factor = 5
## A project-owned compatibility spelling.
pub fn get_option() -> int: factor
## Computes a total.
pub fn total() {}
## Sends a request.
pub fn ask() {}
## Emits a token.
pub fn issue() -> int: 1
"#,
    )
    .unwrap();
    let data = model(root, &["doc", "--path", "partial.u", "--json"]);
    assert_eq!(
        item(&data, "partial.factor")["signature"],
        "pub let factor: int"
    );
    assert_eq!(item(&data, "partial.get_option")["name"], "get_option");
    run(root, &["doc", "--path", "partial.u", "--check"]);
}

#[test]
fn public_module_exports_infer_bindings_and_fields_in_source_order() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--lib", "--name", "measure"]);
    let src = root.join("src");
    fs::create_dir(src.join("math")).unwrap();
    fs::write(
        src.join("lib.u"),
        r#"pub mod math
pub mod labels
pub let answer = math.double(21)
pub const text = math.labels.title()
pub class Record {
    let items = math.values()
}
pub let title = labels.title()
"#,
    )
    .unwrap();
    fs::write(
        src.join("math.u"),
        r#"pub mod labels
pub fn double(n: int) -> int: n + n
pub fn values() -> [float]: [1.0, 2.0]
assert(false, "documentation must never run this")
"#,
    )
    .unwrap();
    fs::write(
        src.join("math/labels.u"),
        "pub fn title() -> str: \"nested\"\n",
    )
    .unwrap();
    fs::write(src.join("labels.u"), "pub fn title() -> bool: true\n").unwrap();
    run(root, &["check", "src"]);
    let data = model(root, &["doc", "--json", "--no-source"]);
    for (id, declaration) in [
        ("measure.answer", "pub let answer: int"),
        ("measure.text", "pub const text: str"),
        ("measure.Record.items", "let items: [float]"),
        ("measure.title", "pub let title: bool"),
    ] {
        let row = item(&data, id);
        assert_eq!(row["signature"], declaration);
        assert_eq!(row["inferred"], true);
    }
    let ids = data["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        &ids[..7],
        &[
            "measure.math",
            "measure.labels",
            "measure.answer",
            "measure.text",
            "measure.Record",
            "measure.Record.items",
            "measure.title"
        ]
    );
    assert!(
        !data
            .to_string()
            .contains("documentation must never run this")
    );
}

#[test]
fn inference_uses_only_the_selected_catalog_and_public_exports() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--lib", "--name", "privacy"]);
    let src = root.join("src");
    fs::write(
        src.join("lib.u"),
        r#"mod internal
pub let fromPrivate = internal.read()
pub let unavailable = internal.secret()
pub let local = 9
"#,
    )
    .unwrap();
    fs::write(
        src.join("internal.u"),
        "pub fn read() -> str: \"text\"\nfn secret() -> bool: true\n",
    )
    .unwrap();
    let public = model(root, &["doc", "--json"]);
    assert_ne!(
        item(&public, "privacy.fromPrivate")["signature"],
        "pub let fromPrivate: str"
    );
    let private = model(root, &["doc", "--private", "--json"]);
    assert_eq!(
        item(&private, "privacy.fromPrivate")["signature"],
        "pub let fromPrivate: str"
    );
    assert_ne!(
        item(&private, "privacy.unavailable")["signature"],
        "pub let unavailable: bool"
    );
    fs::write(src.join("internal.u"), "fn invalid(\n").unwrap();
    let data = model(root, &["doc", "--json"]);
    assert_eq!(
        item(&data, "privacy.local")["signature"],
        "pub let local: int"
    );
}

#[test]
fn grouped_imports_host_stubs_and_cycles_stay_within_selected_files() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("a.u"),
        r#"use b.{name as readName, count}
use metrics.score
pub let local = 1
pub let names = [readName()]
pub let size = count()
pub let fraction = score()
"#,
    )
    .unwrap();
    fs::write(
        root.join("b.u"),
        r#"use a
pub let other = a.local
pub fn name() -> str: "x"
pub fn count() -> int: 2
"#,
    )
    .unwrap();
    fs::write(
        root.join("metrics.ui"),
        "module metrics\nfn score() -> float\n",
    )
    .unwrap();
    let data = model(root, &["doc", "--path", ".", "--json"]);
    for (id, declaration) in [
        ("a.local", "pub let local: int"),
        ("a.names", "pub let names: [str]"),
        ("a.size", "pub let size: int"),
        ("a.fraction", "pub let fraction: float"),
    ] {
        assert_eq!(item(&data, id)["signature"], declaration);
    }
    let single = model(root, &["doc", "--path", "a.u", "--json"]);
    assert_eq!(item(&single, "a.local")["signature"], "pub let local: int");
    assert_ne!(
        item(&single, "a.fraction")["signature"],
        "pub let fraction: float"
    );
    assert_ne!(item(&single, "a.size")["signature"], "pub let size: int");
}

#[test]
fn inherited_constructors_follow_checked_aliases_and_preserve_defaults_across_files() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("base.u"),
        r#"pub class Meter {
    let size: int = 0
    fn init(size: int = 3) { self.size = size }
}
pub class Blank {}
"#,
    )
    .unwrap();
    fs::write(
        root.join("other.u"),
        r#"pub class Meter {
    fn init(
        rows: [int],
        /,
        *,
        # Only the literal belongs in the signature.
        note: str = "x  # y",
    ) {}
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("middle.u"),
        r#"use base.Meter as Parent
pub class Precise: Parent {}
"#,
    )
    .unwrap();
    fs::write(
        root.join("main.u"),
        r#"use middle.*
use other.{Meter as Alternative}
use base.Blank
pub class Final: Precise {}
pub class Tagged: Alternative {}
pub class Empty: Blank {}
assert(Final().size == 3)
assert(Final(size: 7).size == 7)
let sample = Tagged([1], note: "source")
let blank = Empty()
"#,
    )
    .unwrap();
    run(root, &["check", "main.u"]);
    run(root, &["run", "--no-sync", "main.u"]);
    let data = model(root, &["doc", "--path", ".", "--json", "--no-source"]);
    for (id, call) in [
        ("middle.Precise", "Precise(size: int = 3) -> Precise"),
        ("main.Final", "Final(size: int = 3) -> Final"),
        (
            "main.Tagged",
            r##"Tagged(rows: [int], /, *, note: str = "x  # y") -> Tagged"##,
        ),
        ("main.Empty", "Empty() -> Empty"),
    ] {
        assert_eq!(item(&data, id)["constructorSignature"], call, "{id}");
    }
    assert!(!data.to_string().contains("Only the literal"));
    let page = run(root, &["doc", "--path", ".", "Precise()"]);
    assert!(page.contains("Precise(size: int = 3) -> Precise"), "{page}");
    let single = model(root, &["doc", "--path", "middle.u", "--json"]);
    assert!(
        item(&single, "middle.Precise")
            .get("constructorSignature")
            .is_none()
    );
}

#[test]
fn a_generic_base_erases_only_its_own_types_on_an_inherited_constructor() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("base.u"), r#"pub class Basket<Element> {
    fn init<Tag>(items: [(Element, Element)], key: Element, context: Tag, /, *, note: str = "Element") {}
}
"#).unwrap();
    fs::write(
        root.join("main.u"),
        r#"use base.Basket
pub class Local: Basket {}
let mixed = Local([(1, 2)], "other", true)
"#,
    )
    .unwrap();
    run(root, &["check", "main.u"]);
    run(root, &["run", "--no-sync", "main.u"]);
    let data = model(root, &["doc", "--path", ".", "--json"]);
    assert_eq!(
        item(&data, "base.Basket")["constructorSignature"],
        r#"Basket<Tag>(items: [(Element, Element)], key: Element, context: Tag, /, *, note: str = "Element") -> Basket<Element>"#
    );
    assert_eq!(
        item(&data, "main.Local")["constructorSignature"],
        r#"Local<Tag>(items: [(any, any)], key: any, context: Tag, /, *, note: str = "Element") -> Local"#
    );
}

#[test]
fn unknown_class_lineages_do_not_guess_a_zero_argument_or_same_named_constructor() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    for (path, source) in [
        ("left.u", "pub class Sensor { fn init(size: int) {} }\n"),
        ("right.u", "pub class Sensor { fn init(label: str) {} }\n"),
        (
            "conflict.u",
            "use left.Sensor as Base\nuse right.Sensor as Base\npub class Conflict: Base {}\n",
        ),
        ("hidden.u", "class Sensor { fn init(value: int) {} }\n"),
        (
            "private.u",
            "use hidden.Sensor\npub class Private: Sensor {}\n",
        ),
        (
            "wrapped.u",
            "fn keep(value: any) -> any: value\n@keep\npub class Sensor { fn init(code: int) {} }\n",
        ),
        (
            "dynamic.u",
            "use wrapped.Sensor\npub class Dynamic: Sensor {}\n",
        ),
        ("a.u", "use b.B\npub class A: B {}\n"),
        ("b.u", "use a.A\npub class B: A {}\n"),
        (
            "host.ui",
            "module host\nclass Sensor { fn init(n: int) -> () }\n",
        ),
        (
            "adapter.u",
            "use host.Sensor\npub class Adapter: Sensor {}\n",
        ),
    ] {
        fs::write(root.join(path), source).unwrap();
    }
    let data = model(root, &["doc", "--private", "--path", ".", "--json"]);
    for id in [
        "conflict.Conflict",
        "private.Private",
        "dynamic.Dynamic",
        "wrapped.Sensor",
        "a.A",
        "b.B",
        "adapter.Adapter",
    ] {
        let row = item(&data, id);
        assert!(row.get("constructorSignature").is_none(), "{row}");
    }
}
