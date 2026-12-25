//! Resolution shared by static checking, module navigation and Python hosting.
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use u_project::{Analysis, Overlays, analyze, project_from, resolve_module};

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    dep: PathBuf,
}

fn put(base: &Path, name: &str, text: &str) -> PathBuf {
    let path = base.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

impl Fixture {
    fn new(installed: bool) -> Self {
        Self::aliased(installed, "custom-ops")
    }

    fn aliased(installed: bool, alias: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("app");
        let digest = "a".repeat(64);
        let (dep, spec) = if installed {
            put(
                &root,
                "u.lock",
                &format!(
                    r#"version = 1

[[package]]
name = "app"
source = {{ kind = "path", path = "." }}
[package.dependencies]
{alias} = {{ package = "vector-tools", version = "1" }}

[[package]]
name = "vector-tools"
version = "1.0.0"
source = {{ kind = "registry", sha256 = "{digest}" }}
"#
                ),
            );
            (root.join(".u/packages").join(digest), "version = '1'")
        } else {
            (root.parent().unwrap().join("tools"), "path = '../tools'")
        };
        put(
            &root,
            "u.toml",
            &format!(
                "[package]\nname='app'\n[dependencies]\n{alias}={{package='vector-tools',{spec}}}\n"
            ),
        );
        // The consuming graph must not inherit these test-only path requirements.
        put(
            &dep,
            "u.toml",
            "[package]\nname='vector-tools'\nversion='1.0.0'\n[dev-dependencies]\nfixtures={path='../unpublished'}\n",
        );
        fs::create_dir_all(dep.join("src")).unwrap();
        Self {
            _temp: temp,
            root,
            dep,
        }
    }

    fn entry(&self, text: &str) -> PathBuf {
        put(&self.root, "src/main.u", text)
    }

    fn dep(&self, name: &str, text: &str) -> PathBuf {
        put(&self.dep.join("src"), name, text)
    }
}

fn checked(entry: &Path) -> Analysis {
    let result = analyze(entry, &Overlays::default()).unwrap();
    assert!(result.problems.is_empty(), "{:#?}", result.problems);
    result
}

#[test]
fn renamed_library_interface_uses_its_declared_file_name_and_preserves_type_checks() {
    for installed in [false, true] {
        let tree = Fixture::new(installed);
        let main = tree.entry("use custom_ops.add\nlet n: int = add(41, 1)");
        let source = tree.dep("lib.u", "pub fn add(a: int, b: int) -> int { a + b }");
        let interface = tree.dep("lib.ui", "module lib\nfn add(a: int, b: int) -> int");
        let key = (main.clone(), vec!["custom_ops".to_owned()]);
        let graph = checked(&main);
        assert_eq!(graph.paths[&key], source);
        assert_eq!(graph.interfaces[&key], interface);
        assert_eq!(
            resolve_module(&main, &key.1, &Overlays::default()),
            Some(source)
        );

        let overlay = Overlays::from([(
            interface.clone(),
            "module lib\nfn add(a: int, b: int) -> str".to_owned(),
        )]);
        let invalid = analyze(&main, &overlay).unwrap();
        assert!(
            invalid
                .problems
                .iter()
                .any(|problem| problem.path == interface
                    && problem.message.contains("interface for")),
            "{:?}",
            invalid.problems
        );
    }
}

#[test]
fn installed_libraries_hide_binary_and_generic_entry_names_but_expose_public_modules() {
    let tree = Fixture::new(true);
    let main = tree.entry("use custom_ops\nuse helper\nlet n = custom_ops.n + helper.n");
    let entry = tree.dep("lib.u", "pub let n = 40");
    let helper = tree.dep("helper.u", "pub let n = 2");
    tree.dep("main.u", "print(9000)");
    let graph = checked(&main);
    assert_eq!(
        graph.paths[&(main.clone(), vec!["custom_ops".into()])],
        entry
    );
    assert_eq!(graph.paths[&(main.clone(), vec!["helper".into()])], helper);
    for reserved in ["main", "lib"] {
        assert_eq!(
            resolve_module(&main, &[reserved.into()], &Overlays::default()),
            None
        );
        tree.entry(&format!("mod {reserved}"));
        let graph = analyze(&main, &Overlays::default()).unwrap();
        assert!(
            !graph.problems.is_empty(),
            "unexpected import of {reserved}"
        );
        assert!(graph.paths.is_empty());
    }
}

#[test]
fn installed_entry_point_names_only_resolve_when_aliasing_a_real_library() {
    for alias in ["main", "lib", "custom-ops"] {
        let tree = Fixture::aliased(true, alias);
        let name = alias.replace('-', "_");
        let main = tree.entry(&format!("mod {name}"));
        tree.dep("main.u", "print(9000)");
        let key = (main.clone(), vec![name]);
        assert_eq!(resolve_module(&main, &key.1, &Overlays::default()), None);
        let graph = analyze(&main, &Overlays::default()).unwrap();
        assert!(!graph.problems.is_empty(), "unexpected import of {alias}");
        assert!(graph.paths.is_empty());

        let library = tree.dep("lib.u", "pub let value = 42");
        assert_eq!(checked(&main).paths[&key], library);
    }
}

#[test]
fn user_sources_shadow_an_installed_alias_which_precedes_accidental_module_names() {
    let tree = Fixture::new(true);
    let main = tree.entry("use custom_ops\nlet n: int = custom_ops.value");
    let entry = tree.dep("lib.u", "pub let value = 42");
    tree.dep("custom_ops.u", "pub let unrelated = 11");
    let key = (main.clone(), vec!["custom_ops".to_owned()]);
    assert_eq!(checked(&main).paths[&key], entry);
    let local = put(&tree.root, "src/custom_ops.u", "pub let value = 10");
    assert_eq!(checked(&main).paths[&key], local);
}

#[test]
fn legacy_path_projects_still_resolve_explicit_modules_before_library_fallback() {
    let tree = Fixture::new(false);
    let main = tree.entry("use custom_ops\nlet n: int = custom_ops.value");
    tree.dep("lib.u", "pub let other = 42");
    let explicit = tree.dep("custom_ops.u", "pub let value = 7");
    assert_eq!(
        checked(&main).paths[&(main, vec!["custom_ops".into()])],
        explicit
    );
}

#[test]
fn python_host_preflight_checks_even_a_renamed_installed_library_without_its_dev_dependencies() {
    let tree = Fixture::new(true);
    let main = tree.entry("use custom_ops\npub fn value() -> int { custom_ops.answer() }");
    let entry = tree.dep(
        "lib.u",
        "pub fn answer() -> int { extern c \"fixture\" { fn read() -> int }; read() }",
    );
    assert!(
        project_from(&entry)
            .unwrap()
            .unwrap()
            .dependencies
            .is_empty()
    );
    let mut graph = checked(&main);
    graph.check_python_host();
    assert_eq!(graph.problems.len(), 1, "{:?}", graph.problems);
    assert_eq!(graph.problems[0].path, entry);
    assert!(graph.problems[0].message.contains("extern C"));
}
