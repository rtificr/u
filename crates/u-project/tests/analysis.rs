use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use u_project::{Analysis, Overlays, analyze, analyze_many, project_from, resolve_module};

struct Tree(TempDir);
impl Tree {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }
    fn put(&self, name: &str, contents: &str) -> PathBuf {
        let file = self.path(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, contents).unwrap();
        file
    }
    fn package(&self, name: &str, dependencies: &str) {
        self.put(
            &format!("{name}/u.toml"),
            &format!(
                "[package]\nname = \"sample\"\nversion = \"1.2.3\"\n[dependencies]\n{dependencies}"
            ),
        );
        fs::create_dir_all(self.path(&format!("{name}/src"))).unwrap();
    }
    fn check(&self, file: &str) -> Analysis {
        analyze(&self.path(file), &Default::default()).unwrap()
    }
}
fn clean(graph: &Analysis) {
    assert!(graph.problems.is_empty(), "{:?}", graph.problems);
}
fn has_problem_at(graph: &Analysis, path: &Path) {
    assert!(
        graph.problems.iter().any(|p| p.path == path),
        "{:?}",
        graph.problems
    );
}
#[test]
fn nested_imports_use_the_defining_file_and_its_own_dependencies() {
    let tree = Tree::new();
    tree.package("app", "lib = { path = \"../a#b\" } # real comment");
    tree.package("a#b", "another = { path = \"../leaf\" }");
    tree.package("leaf", "");
    let main = tree.put(
        "app/tests/run.u",
        "use helper\nuse lib\nassert(helper.x == lib.f())",
    );
    let helper = tree.put("app/src/helper.u", "pub let x = 2");
    let lib = tree.put(
        "a#b/src/lib.u",
        "pub fn f() -> int { use support; support.n }",
    );
    let support = tree.put("a#b/src/lib/support.u", "use value\npub let n = value.n");
    tree.put("a#b/src/support.u", "pub let n: int = false");
    let leaf = tree.put("leaf/src/value.u", "pub let n = 2");
    let graph = tree.check("app/tests/run.u");
    clean(&graph);
    assert_eq!(graph.paths[&(main.clone(), vec!["helper".into()])], helper);
    assert_eq!(graph.paths[&(main, vec!["lib".into()])], lib);
    assert_eq!(graph.paths[&(lib, vec!["support".into()])], support);
    assert_eq!(graph.paths[&(support, vec!["value".into()])], leaf);
    assert_eq!(graph.programs.len(), 5);
}
#[test]
fn generator_bodies_resolve_imports_and_publish_ordinary_iterator_signatures() {
    let tree = Tree::new();
    let stream = tree.put(
        "samples.u",
        "pub fn* labels() -> Iterator<int> { use source; yield from source.rows }",
    );
    let interface = tree.put("samples.ui", "module samples\nfn labels() -> Iterator<int>");
    let source = tree.put("source.u", "pub let rows = [2, 4, 6]");
    let main = tree.put(
        "main.u",
        "use samples.labels\nlet data: [int] = collect(labels())",
    );
    let graph = tree.check("main.u");
    clean(&graph);
    assert_eq!(graph.paths[&(main, vec!["samples".into()])], stream);
    assert_eq!(
        graph.paths[&(stream.clone(), vec!["source".into()])],
        source
    );
    clean(&tree.check("samples.ui"));

    tree.put("samples.ui", "module samples\nfn labels() -> Iterator<str>");
    has_problem_at(&tree.check("samples.ui"), &interface);
    tree.put("samples.ui", "module samples\nfn labels() -> Iterator<int>");
    tree.put("source.u", r#"pub let rows = ["a", "b"]"#);
    has_problem_at(&tree.check("main.u"), &stream);
}

#[test]
fn generator_yield_operands_participate_in_import_and_host_policy_checks() {
    let tree = Tree::new();
    let source = tree.put("source.u", "pub let item = 4");
    let batches = tree.put("batches.u", "pub let values = [5, 6]");
    let data = tree.put(
        "data.u",
        r#"
pub fn* rows(flag: bool) -> Iterator<int> {
    yield if flag { use source; source.item } else: 1
    yield from if flag { use batches; batches.values } else: [2, 3]
    yield if flag { extern c "fixture" { fn read() -> int }; read() } else: 0
}
"#,
    );
    tree.put("main.u", "use data");
    let mut graph = tree.check("main.u");
    clean(&graph);
    assert_eq!(graph.paths[&(data.clone(), vec!["source".into()])], source);
    assert_eq!(
        graph.paths[&(data.clone(), vec!["batches".into()])],
        batches
    );
    graph.check_python_host();
    assert_eq!(graph.problems.len(), 1, "{:?}", graph.problems);
    let problem = &graph.problems[0];
    assert_eq!(problem.path, data);
    assert!(problem.message.contains("extern C"));
    assert_eq!(
        &graph.sources[&data][problem.span.clone()],
        r#"extern c "fixture" { fn read() -> int }"#
    );
}

#[test]
fn malformed_packages_do_not_silently_become_standalone_scripts() {
    let tree = Tree::new();
    let main = tree.put("app/src/main.u", "print(1)");
    assert!(project_from(&main).unwrap().is_none());
    for manifest in [
        "[package]\nversion='1'",
        "[package]\nname='a'\nname='b'",
        "[package]\nname='A'",
        "[package]\nname='a'\nversion='bad'",
        "[package]\nname='app'\n[dependencies]\nm='1.0'",
        "[package]\nname='app'\n[dependencies]\nm={path='missing'}",
        "[package]\nname='app'\n[dependencies]\nm={path='../app'}",
        "[package]\nname='app'\n[dependencies]\nm={pah='.'}",
    ] {
        tree.put("app/u.toml", manifest);
        let error = project_from(&main).unwrap_err();
        assert_eq!(error.path, tree.path("app/u.toml"));
        assert!(analyze(&main, &Default::default()).is_err(), "{manifest}");
    }
    tree.package("app", "b = { path = '../b' }");
    tree.package("b", "app = { path = '../app' }");
    assert!(
        project_from(&main)
            .unwrap_err()
            .message
            .contains("cyclic path dependency")
    );
}
#[test]
fn dependency_conflict_is_reported_unless_a_local_module_shadows_both() {
    let tree = Tree::new();
    tree.package("app", "a={path='../a'}\nb={path='../b'}");
    let main = tree.put("app/src/main.u", "use tool\nlet x: int = tool.x");
    for name in ["a", "b"] {
        tree.package(name, "");
        tree.put(&format!("{name}/src/tool.u"), "pub let x = \"foreign\"");
        tree.put(&format!("{name}/src/tool.ui"), "module tool\nlet x: str");
    }
    let graph = tree.check("app/src/main.u");
    assert!(
        graph
            .problems
            .iter()
            .any(|p| p.message.contains("ambiguous module"))
    );
    let tool = tree.put("app/src/tool.u", "pub let x = 2");
    let graph = tree.check("app/src/main.u");
    clean(&graph);
    assert_eq!(graph.paths[&(main.clone(), vec!["tool".into()])], tool);
    assert!(graph.interfaces.is_empty());
    assert_eq!(
        resolve_module(&main, &["tool".into()], &Overlays::default()),
        Some(tool)
    );
}
#[test]
fn unsaved_interfaces_sources_and_syntax_failures_are_shared() {
    let tree = Tree::new();
    let main = tree.put("main.u", "use lib\nprint(lib.x)");
    let lib = tree.path("lib.u");
    let interface = tree.path("lib.ui");
    let mut overlays = Overlays::from([
        (lib.clone(), "pub let x = 2".into()),
        (interface.clone(), "module lib\nlet x: int".into()),
    ]);
    let graph = analyze(&main, &overlays).unwrap();
    clean(&graph);
    assert!(graph.interface_programs.contains_key(&interface));
    assert!(graph.parse_failures.is_empty());
    overlays.insert(lib.clone(), "pub let x =".into());
    overlays.insert(
        interface.clone(),
        "module lib\nclass Broken { let name: str".into(),
    );
    let graph = analyze(&main, &overlays).unwrap();
    assert!(graph.parse_failures.contains(&lib));
    assert!(graph.parse_failures.contains(&interface));
    assert_eq!(graph.sources[&lib], overlays[&lib]);
}
#[test]
fn cycles_and_unreachable_errors_are_stable_across_roots() {
    let tree = Tree::new();
    let main = tree.put("main.u", "use a");
    let a = tree.put("a.u", "use b");
    let b = tree.put("b.u", "use a");
    let unused = tree.put("unused.u", "let x: int = true");
    let graph = analyze_many(&[main, a, b.clone(), unused.clone()], &Default::default());
    has_problem_at(&graph, &b);
    has_problem_at(&graph, &unused);
    assert_eq!(
        graph
            .problems
            .iter()
            .filter(|p| p.message.contains("cyclic module"))
            .count(),
        1
    );
    assert_eq!(graph.programs.len(), 4);
}
#[test]
fn interfaces_validate_module_identity_and_signatures_even_when_checked_directly() {
    let tree = Tree::new();
    tree.put("lib.u", "pub fn f(n: int) -> int: n");
    let interface = tree.put("lib.ui", "module wrong\nfn f(n: int) -> int");
    has_problem_at(&tree.check("lib.u"), &interface);
    tree.put("lib.ui", "module lib\nfn f(n: int) -> str");
    has_problem_at(&tree.check("lib.ui"), &interface);
    tree.put("lib.ui", "module lib\nfn f(n: int) -> int");
    clean(&tree.check("lib.ui"));
    for code in [
        "use lib.f\nf(\"bad\")",
        "use lib as other\nother.f(false)",
        "use lib.{f as invoke}\ninvoke(false)",
        "use lib.*\nf(false)",
    ] {
        let main = tree.put("main.u", code);
        has_problem_at(&tree.check("main.u"), &main);
    }
}
#[test]
fn unresolved_python_stays_dynamic_but_mod_requires_a_u_source() {
    let tree = Tree::new();
    tree.put(
        "main.u",
        "use some_unknown_package\nsome_unknown_package.method(1)",
    );
    clean(&tree.check("main.u"));
    let main = tree.put("main.u", "mod absent");
    has_problem_at(&tree.check("main.u"), &main);
    tree.put("main.u", "use external.f\nf(1)");
    tree.put("external.ui", "module external\nfn f(x: str) -> ()");
    has_problem_at(&tree.check("main.u"), &main);
    tree.put("main.u", "use external.f\nf(\"s\")");
    clean(&tree.check("main.u"));
}

#[test]
fn parse_cache_reuses_equal_text_but_rechecks_every_import_edge() {
    let tree = Tree::new();
    let main = tree.put("main.u", "use lib\nlet n: int = lib.x");
    let interface = tree.put("lib.ui", "module lib\nlet x: int");
    let paths = [main.clone()];
    let mut cache = u_project::AnalysisCache::default();
    let mut overlays = Overlays::default();
    clean(&cache.analyze_many(&paths, &overlays));
    assert_eq!(cache.hits(), 0);
    clean(&cache.analyze_many(&paths, &overlays));
    assert_eq!(cache.hits(), 2);
    overlays.insert(interface.clone(), "module lib\nlet x: str".into());
    has_problem_at(&cache.analyze_many(&paths, &overlays), &main);
    assert_eq!(cache.hits(), 3);
    overlays.clear();
    clean(&cache.analyze_many(&paths, &overlays));
    let implementation = tree.put("lib.u", "pub let x = \"bad\"");
    has_problem_at(&cache.analyze_many(&paths, &overlays), &interface);
    overlays.insert(implementation, "pub let x = 42".into());
    clean(&cache.analyze_many(&paths, &overlays));
    cache.clear();
    assert_eq!(cache.hits(), 0);
}

#[test]
fn one_precise_diagnostic_per_missing_module_or_bad_interface_declaration() {
    let tree = Tree::new();
    let main = tree.put("main.u", "mod absent");
    let graph = tree.check("main.u");
    assert_eq!(graph.problems.len(), 1, "{:?}", graph.problems);
    assert!(graph.problems[0].message.contains("absent"));

    tree.put("main.u", "use lib");
    let source = tree.put("lib.u", "pub fn read() -> int: 4");
    for (contents, expected) in [
        ("# 匿名\nmodule wrong.modname\nlet x: int", "wrong.modname"),
        ("module lib\nfn read() -> str", "fn read() -> str"),
    ] {
        let file = tree.put("lib.ui", contents);
        let graph = analyze_many(
            &[main.clone(), file.clone(), source.clone()],
            &Default::default(),
        );
        assert_eq!(graph.problems.len(), 1, "{:?}", graph.problems);
        let problem = &graph.problems[0];
        assert_eq!(problem.path, file);
        assert_eq!(&contents[problem.span.clone()], expected);
        assert!(graph.interface_programs.contains_key(&file));
    }
}

#[test]
fn repl_failure_scopes_preserve_syntax_and_do_not_leak_into_cached_project_checks() {
    let tree = Tree::new();
    tree.put("helper.u", "let private = 1\npub let value = private + 2\n");
    let path = tree.path("<repl>.u");
    let text = "use helper\nlet bad = helper.value / 0; let skipped = 1\nlet bad = 2\nlet skipped = 3\nbad + skipped\n";
    let overlays = Overlays::from([(path.clone(), text.to_owned())]);
    let mut cache = u_project::AnalysisCache::default();
    let failure = 1..3;
    let repl = cache.analyze_repl(&path, text.to_owned(), std::slice::from_ref(&failure));
    clean(&repl);
    let span = text.find("helper.value").unwrap();
    assert!(repl.expr_types[&path].iter().any(|(s, _)| s.start == span));
    let raw = cache.analyze_many(std::slice::from_ref(&path), &overlays);
    assert!(cache.hits() > 0);
    assert_eq!(raw.programs[&path], repl.programs[&path]);
    assert!(
        raw.problems
            .iter()
            .any(|p| p.message.contains("duplicate declaration")),
        "{:?}",
        raw.problems
    );
}

#[test]
fn repl_unexecuted_suffix_is_hidden_after_a_failed_tuple_assignment() {
    let tree = Tree::new();
    let helper = tree.put("helper.u", "pub let value = 1");
    let path = tree.path("<repl>.u");
    let text = r#"let x, y = 3, 4
x, y = if true { use helper; [helper.value] } else: [x]; let skipped = x
let skipped = y
x, y = y, x
"#;
    let mut cache = u_project::AnalysisCache::default();
    let failed = 1..3;
    let result = cache.analyze_repl(&path, text.to_owned(), std::slice::from_ref(&failed));
    clean(&result);
    assert_eq!(result.paths[&(path.clone(), vec!["helper".into()])], helper);
    assert_eq!(
        result.programs[&path],
        u_syntax::parse("repl", text).unwrap()
    );
    let overlays = Overlays::from([(path.clone(), text.to_owned())]);
    let raw = cache.analyze_many(std::slice::from_ref(&path), &overlays);
    assert_eq!(raw.programs[&path], result.programs[&path]);
    assert!(
        raw.problems
            .iter()
            .any(|p| p.message.contains("duplicate declaration"))
    );
}

#[test]
fn wildcard_exports_come_from_the_checked_interface_for_each_importer() {
    let tree = Tree::new();
    let file = tree.put(
        "main.u",
        "use extras.*; use empty.*; use dynamic.*; use python.*",
    );
    tree.put(
        "extras.ui",
        "module extras\nfn scale(x: int) -> int\nlet offset: int",
    );
    tree.put("empty.ui", "module empty");
    let graph = tree.check("main.u");
    clean(&graph);
    let names = |module: &str| {
        graph
            .wildcard_exports
            .get(&(file.clone(), vec![module.to_owned()]))
    };
    assert_eq!(names("extras").unwrap(), &["offset", "scale"]);
    assert!(names("empty").unwrap().is_empty());
    assert!(names("dynamic").is_none());
    assert!(names("python").unwrap().iter().any(|name| name == "iter"));
}
