use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use u_runtime::{Interpreter, RuntimeError, Value};

struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ulang-runtime-{}-{stamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
    fn file(&self, name: &str, source: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, source).unwrap();
        path
    }
    fn run(&self, vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
        let main = self.file("main.u", text);
        let name = main.display().to_string();
        let program = u_syntax::parse(&name, text).unwrap_or_else(|e| panic!("{e} in {text}"));
        vm.run(&program, name, text)
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn imported_functions_fields_and_methods_resolve_relative_to_their_own_file() {
    let project = Project::new();
    project.file("support.u", "pub let answer = 99");
    project.file("lib/support.u", "pub let answer = 1");
    project.file(
        "lib.u",
        r#"
pub fn answer() -> int { use support; support.answer }
pub class Source {
    let field = answer()
    fn get() -> int { use support; support.answer }
}
pub fn factory() -> any { || { use support; support.answer } }
"#,
    );
    let value = project
        .run(
            &mut Interpreter::default(),
            r#"
use lib
let item = lib.Source()
let closure = lib.factory()
(lib.answer(),item.field,item.get(),closure())
"#,
        )
        .unwrap();
    assert_eq!(value.to_string(), "(1, 1, 1, 1)");
}

#[test]
fn diagnostics_keep_defining_source_and_trace_with_unicode_boundaries() {
    let project = Project::new();
    let dependency = "pub fn bad() -> int {\n    let label = \"🌱\"\n    2 / 0\n}";
    let file = project.file("lib.u", dependency);
    let caller = "use lib\nlib.bad()";
    let error = project
        .run(&mut Interpreter::default(), caller)
        .unwrap_err();
    assert_eq!(Path::new(error.src.name()), file);
    assert_eq!(error.src.inner(), dependency);
    let start = error.span.offset();
    assert_eq!(&dependency[start..start + error.span.len()], "2 / 0");
    let site = error.trace.first().unwrap();
    assert!(site.src.name().ends_with("main.u"));
    assert_eq!(
        &caller[site.span.offset()..][..site.span.len()],
        "lib.bad()"
    );
    let bad = project.file("parse.u", "pub let value = ]");
    let error = project
        .run(&mut Interpreter::default(), "let earlier = 0\nuse parse")
        .unwrap_err();
    assert_eq!(Path::new(error.src.name()), bad);
    assert!(error.span.offset() > 0);
    let import = &error.trace[0];
    assert_eq!(
        &import.src.inner()[import.span.offset()..][..import.span.len()],
        "use parse"
    );
}

#[test]
fn failed_modules_are_never_published_and_cycles_report_the_path() {
    let project = Project::new();
    project.file("broken.u", "pub let x = 1\nmissing");
    let mut vm = Interpreter::default();
    let error = project.run(&mut vm, "use broken\nbroken.x").unwrap_err();
    assert!(error.message.contains("missing"));
    project.file("broken.u", "pub let x = 2");
    assert_eq!(
        project
            .run(&mut vm, "use broken\nbroken.x")
            .unwrap()
            .to_string(),
        "2"
    );
    project.file("a.u", "use b\npub let a = 1");
    project.file("b.u", "use a\npub let b = 2");
    let error = project.run(&mut vm, "use a").unwrap_err();
    assert!(
        error.message.contains("cycle")
            && error.message.contains("a.u")
            && error.message.contains("b.u"),
        "{error}"
    );
    project.file("b.u", "pub let b = 2");
    assert_eq!(project.run(&mut vm, "use a\na.a").unwrap().to_string(), "1");
}

#[test]
fn modules_are_isolated_and_only_publish_top_level_declarations() {
    let project = Project::new();
    project.file("private.u", "pub let visible = secret");
    assert!(
        project
            .run(&mut Interpreter::default(), "let secret=3\nuse private")
            .unwrap_err()
            .message
            .contains("secret")
    );
    project.file("bad.u", "fn leak() { pub let x=1 }\nleak()");
    assert!(
        project
            .run(&mut Interpreter::default(), "use bad")
            .unwrap_err()
            .message
            .contains("module scope")
    );
    project.file(
        "state.u",
        "pub let numbers=[1]\npub fn read() -> [int]: numbers\nlet hidden=2",
    );
    let value = project
        .run(
            &mut Interpreter::default(),
            "use state\nuse state.numbers as a\na.push(2)\nstate.numbers[0] = 9\nstate.read()",
        )
        .unwrap();
    assert_eq!(value.to_string(), "[9, 2]");
    assert!(
        project
            .run(&mut Interpreter::default(), "use state.hidden")
            .unwrap_err()
            .message
            .contains("does not export")
    );
}

#[test]
fn checked_resolution_table_and_snapshots_are_authoritative() {
    let project = Project::new();
    let entry = project.file("main.u", "");
    let checked = "pub let answer=41\npub fn bump() { answer++ }";
    let target = project.file("real.u", checked);
    project.file("alias.u", "pub let answer=9000");
    project.file("notChecked.u", "pub let surprise=1");
    let mut vm = Interpreter::default();
    vm.set_module_paths(HashMap::from([
        ((entry.clone(), vec!["alias".into()]), target.clone()),
        ((entry, vec!["second".into()]), target.clone()),
    ]));
    vm.set_module_sources(HashMap::from([(
        target.clone(),
        (
            checked.into(),
            u_syntax::parse(target.display().to_string(), checked).unwrap(),
        ),
    )]));
    project.file("real.u", "pub let answer=999");
    assert_eq!(
        project
            .run(
                &mut vm,
                "use alias\nuse second\nalias.bump()\nsecond.answer"
            )
            .unwrap()
            .to_string(),
        "42"
    );
    let error = project.run(&mut vm, "use notChecked").unwrap_err();
    assert!(error.message.contains("not found"));
}

#[test]
fn qualified_and_aliased_annotations_preserve_nominal_owners() {
    let project = Project::new();
    let declarations = r#"
pub interface Marked { fn number() -> int }
pub class Box { let n = 3 }
impl Marked for Box { fn number() -> int: self.n }
pub enum Color { Red Blue }
pub fn accept(input: Box) -> Box: input
pub fn get() -> Color: Red
"#;
    project.file("left.u", declarations);
    project.file("right.u", declarations);
    let value = project
        .run(
            &mut Interpreter::default(),
            r#"
use left
use left.Color as Shade
use left.Box as Item
use left.Marked as Contract
let x: left.Box = left.Box()
let y: Item = left.accept(x)
let color: Shade = Shade.Red
let mark: Contract = y
let items: [left.Box] = [x]
fn same(v: any) -> Item: v
let tones: Option<Shade> = Some(left.get())
let n = match color { Shade.Red: same(items[0]).n Shade.Blue: 0 }
(n,mark.number(),tones,color == left.get())
"#,
        )
        .unwrap();
    assert_eq!(value.to_string(), "(3, 3, Some(Red), true)");
    for expr in [
        "let wrong: left.Box = right.Box()",
        "let wrong: left.Color = right.Red",
        "let wrong: left.Marked = right.Box()",
        "let a: [left.Box] = []\na.push(right.Box())",
        "let x: Option<left.Color> = Some(right.get())",
        "left.accept(right.Box())",
        "fn wrong(v:any) -> left.Box: v\nwrong(right.Box())",
        "match left.Red { right.Red: 0 right.Blue: 1 }",
    ] {
        let source = format!("use left\nuse right\n{expr}");
        let err = project
            .run(&mut Interpreter::default(), &source)
            .unwrap_err();
        assert!(
            err.message.contains("expected") || err.message.contains("belong"),
            "{source}\n{err}"
        );
    }
}

#[test]
fn deeply_nested_imports_fail_cleanly_and_can_be_retried() {
    let project = Project::new();
    for i in 0..32 {
        project.file(&format!("deep{i}.u"), &format!("use deep{}", i + 1));
    }
    project.file("deep32.u", "pub let x=1");
    let mut vm = Interpreter::default();
    let error = project.run(&mut vm, "use deep0").unwrap_err();
    assert!(error.message.contains("nesting limit"), "{error}");
    assert_eq!(error.trace.len(), 8);
    project.file("deep0.u", "pub let x=42");
    let result = project.run(&mut vm, "use deep0\ndeep0.x").unwrap();
    assert!(matches!(result, Value::Int(42)));
}

#[test]
fn foreign_loading_retains_the_importing_file_through_escaped_callbacks() {
    use std::{cell::RefCell, rc::Rc};
    let project = Project::new();
    let dependency = project.file("dep.u", "pub fn deferred() -> any { use addon; addon }");
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    let mut vm = Interpreter::default();
    vm.set_foreign_module_loader_with_source(move |name, path| {
        log.borrow_mut().push((name.to_owned(), path.to_owned()));
        Ok(Value::Int(42))
    });
    let function = project.run(&mut vm, "use dep\ndep.deferred").unwrap();
    assert!(seen.borrow().is_empty());
    let context = vm.callback_context();
    for _ in 0..2 {
        let result = context
            .call_value(function.clone(), Default::default())
            .unwrap();
        assert!(matches!(result, Value::Int(42)));
    }
    assert_eq!(&*seen.borrow(), &[("addon".into(), dependency)]);
}
