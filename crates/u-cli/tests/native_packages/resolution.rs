use super::{Workspace, fs};
use u_project::package::Origin;

impl Workspace {
    fn release(&self, name: &str, version: &str, deps: &str, code: &str) {
        let root = format!("release-{name}-{version}");
        fs::create_dir_all(self.path(&root).join("src")).unwrap();
        self.write(
            &format!("{root}/u.toml"),
            &format!("[package]\nname='{name}'\nversion='{version}'\n[dependencies]\n{deps}\n"),
        );
        self.write(&format!("{root}/src/lib.u"), code);
        self.run(&root, &["sync", "--offline"]);
        self.run(&root, &["publish", "--locked"]);
    }

    fn clone_metadata(&self, src: &str, dest: &str) {
        fs::create_dir_all(self.path(dest).join("src")).unwrap();
        for file in ["u.toml", "u.lock", "src/main.u"] {
            fs::copy(self.path(src).join(file), self.path(dest).join(file)).unwrap();
        }
    }

    fn selected(&self, root: &str, name: &str) -> String {
        self.lock(root)
            .managed(name)
            .unwrap()
            .version
            .clone()
            .unwrap()
    }
}

#[test]
fn backtracks_across_siblings_and_rejects_an_unsatisfiable_change_atomically() {
    let ws = Workspace::new();
    for (version, value) in [("1.0.0", 20), ("2.0.0", 50)] {
        ws.release(
            "core-data",
            version,
            "",
            &format!("pub let base: int = {value}\n"),
        );
        ws.release(
            "left",
            version,
            &format!("core-data = '={version}'"),
            "use core_data\npub fn value() -> int { core_data.base }\n",
        );
    }
    ws.release(
        "right",
        "1.0.0",
        "core-data='1'",
        "use core_data\npub fn value() -> int { core_data.base + 2 }\n",
    );
    ws.run("", &["new", "app"]);
    ws.run("app", &["add", "--native", "left@*", "right"]);
    assert_eq!(ws.selected("app", "left"), "1.0.0");
    assert_eq!(ws.selected("app", "core-data"), "1.0.0");
    ws.write(
        "app/src/main.u",
        "use left\nuse right\nprint(left.value() + right.value())\n",
    );
    ws.run("app", &["check"]);
    assert_eq!(ws.run("app", &["run", "--locked"]), "42\n");
    let tree = ws.run("app", &["tree"]);
    assert!(
        tree.contains("core-data v1.0.0") && tree.contains("(*)"),
        "{tree}"
    );
    let before = ws.snapshot("app");
    let error = ws.reject("app", &["add", "--native", "left@^2"]);
    assert!(error.contains("core-data"), "{error}");
    assert_eq!(before, ws.snapshot("app"));
    assert_eq!(ws.run("app", &["run", "--frozen"]), "42\n");
    ws.run("app", &["remove", "--native", "right"]);
    assert_eq!(ws.selected("app", "left"), "1.0.0");
    ws.run("app", &["update", "--native", "left"]);
    assert_eq!(ws.selected("app", "left"), "2.0.0");
    assert_eq!(ws.selected("app", "core-data"), "2.0.0");
}

#[test]
fn immutable_archives_are_shared_between_projects_and_recoverable_from_vendor() {
    let ws = Workspace::new();
    ws.release("arith", "1.0.0", "", "pub let answer = 42\n");
    ws.run("", &["new", "app"]);
    ws.run("app", &["add", "--native", "arith"]);
    ws.write("app/src/main.u", "use arith\nprint(arith.answer)\n");
    let hash = ws
        .lock("app")
        .managed("arith")
        .unwrap()
        .source
        .checksum()
        .unwrap()
        .to_owned();
    let object = ws.path(&format!("cache/archives-v1/{hash}.upkg"));
    let cached = fs::metadata(&object).unwrap().modified().unwrap();
    ws.clone_metadata("app", "copy");
    fs::rename(ws.path("registry"), ws.path("hidden")).unwrap();
    let fail = ws.reject("copy", &["sync", "--locked", "--check"]);
    assert!(fail.contains("not installed"), "{fail}");
    assert!(!ws.path("copy/.u").exists());
    ws.run("copy", &["sync", "--offline", "--locked"]);
    assert_eq!(ws.run("copy", &["run", "--locked"]), "42\n");
    assert_eq!(fs::metadata(&object).unwrap().modified().unwrap(), cached);
    assert_eq!(
        fs::read_dir(ws.path("cache/archives-v1")).unwrap().count(),
        1
    );
    assert_eq!(
        ws.run("copy", &["cache", "--native", "dir"]).trim(),
        ws.path("cache").to_str().unwrap()
    );
    assert!(
        ws.run("copy", &["cache", "--native", "list"])
            .contains("arith 1.0.0")
    );
    assert!(
        ws.run("copy", &["cache", "--native", "verify"])
            .contains("1 U archive")
    );
    ws.run("copy", &["vendor", "../vendor", "--offline"]);
    ws.clone_metadata("app", "third");
    fs::rename(ws.path("cache"), ws.path("old-cache")).unwrap();
    ws.reject("third", &["sync", "--frozen", "--offline"]);
    ws.run(
        "third",
        &["sync", "--frozen", "--offline", "--vendor", "../vendor"],
    );
    assert_eq!(ws.run("third", &["run", "--no-sync"]), "42\n");
}

#[test]
fn unchanged_locks_do_not_drift_and_targeted_upgrades_stay_in_range() {
    let ws = Workspace::new();
    for name in ["math-base", "vectors"] {
        ws.release(name, "1.0.0", "", "pub let value = 1\n");
    }
    ws.run("", &["new", "app"]);
    ws.run("app", &["add", "--native", "math-base", "vectors"]);
    let original = ws.snapshot("app");
    for v in ["1.1.0", "1.2.0-alpha.1", "2.0.0"] {
        for name in ["math-base", "vectors"] {
            ws.release(name, v, "", "pub let value = 2\n");
        }
    }
    ws.run("app", &["lock"]);
    ws.run("app", &["sync"]);
    ws.run("app", &["update", "--dry-run"]);
    assert_eq!(original, ws.snapshot("app"));
    assert!(
        ws.run("app", &["outdated"])
            .contains("math-base 1.0.0 -> 2.0.0")
    );
    ws.run("app", &["update", "--native", "math-base"]);
    assert_eq!(ws.selected("app", "math-base"), "1.1.0");
    assert_eq!(ws.selected("app", "vectors"), "1.0.0");
    ws.run("app", &["update"]);
    assert_eq!(ws.selected("app", "vectors"), "1.1.0");
    ws.run("app", &["add", "--native", "--exact", "vectors@1.0.0"]);
    ws.run("app", &["update"]);
    assert_eq!(ws.selected("app", "vectors"), "1.0.0");
    let metadata: serde_json::Value = serde_json::from_str(&ws.run("app", &["metadata"])).unwrap();
    assert_eq!(metadata["package"].as_array().unwrap().len(), 3);
    assert!(!ws.read("app/u.lock").contains("alpha.1"));
}

#[test]
fn corrupt_cache_or_replaced_same_version_is_a_hard_failure() {
    let ws = Workspace::new();
    ws.release("tensor", "1.0.0", "", "pub let value = 1\n");
    ws.run("", &["new", "app"]);
    ws.run("app", &["add", "--native", "tensor"]);
    ws.clone_metadata("app", "clone");
    let prior = ws.snapshot("clone");
    let lock = ws.lock("app");
    let Origin::Registry { sha256 } = &lock.managed("tensor").unwrap().source else {
        panic!()
    };
    ws.write(&format!("cache/archives-v1/{sha256}.upkg"), "{}");
    ws.reject("clone", &["sync", "--locked"]);
    ws.reject("clone", &["cache", "verify", "--native"]);
    assert_eq!(ws.snapshot("clone"), prior);
    fs::rename(ws.path("cache"), ws.path("broken")).unwrap();
    fs::rename(ws.path("registry"), ws.path("first")).unwrap();
    ws.release("tensor", "1.0.0", "", "pub let value = 999\n");
    assert!(
        ws.reject("clone", &["sync", "--locked"])
            .contains("checksum")
    );
    assert_eq!(ws.snapshot("clone"), prior);
    assert!(!ws.path("clone/.u/packages").exists());
    assert_eq!(ws.selected("app", "tensor"), "1.0.0");
}

#[test]
fn changes_to_transitive_local_requirements_are_part_of_the_lock() {
    let ws = Workspace::new();
    for name in ["a", "b", "c"] {
        ws.run("", &["new", name, "--lib"]);
    }
    ws.run("a", &["add", "--path", "../b"]);
    ws.run("b", &["add", "--path", "../c"]);
    let before = ws.snapshot("a");
    ws.reject("a", &["lock", "--check"]);
    ws.reject("a", &["run", "--locked"]);
    assert_eq!(before, ws.snapshot("a"));
    ws.run("a", &["sync"]);
    ws.run("a", &["sync", "--check", "--locked"]);
    assert_eq!(ws.lock("a").package.len(), 3);
}

#[test]
fn offline_add_uses_the_registry_scoped_cache_even_without_a_lock() {
    let ws = Workspace::new();
    ws.release("kit", "1.2.0", "", "pub let value = 42\n");
    ws.run("", &["new", "app"]);
    ws.run("app", &["add", "--native", "kit"]);
    fs::rename(ws.path("registry"), ws.path("disconnected")).unwrap();
    ws.run("", &["new", "independent"]);
    let before = ws.snapshot("independent");
    ws.reject(
        "independent",
        &["add", "--registry", "../unrelated", "--offline", "kit"],
    );
    assert_eq!(ws.snapshot("independent"), before);
    ws.run("independent", &["add", "--native", "--offline", "kit"]);
    assert_eq!(ws.selected("independent", "kit"), "1.2.0");
    assert_eq!(
        ws.run("independent", &["run", "-c", "use kit\nprint(kit.value)"]),
        "42\n"
    );
}

#[test]
fn missing_uv_keeps_the_previous_native_lock_and_install_marker() {
    let ws = Workspace::new();
    ws.run("", &["new", "app", "--python"]);
    ws.run("", &["new", "tools", "--lib"]);
    ws.run("app", &["add", "--path", "../tools"]);
    ws.run("tools", &["version", "minor"]);
    let before = ws.snapshot("app");
    let stamp = ws.read("app/.u/installed");
    for cmd in ["lock", "sync", "update"] {
        let err = ws.reject("app", &[cmd, "--offline"]);
        assert!(err.contains("Install uv"), "{err}");
        assert_eq!(ws.snapshot("app"), before);
        assert_eq!(ws.read("app/.u/installed"), stamp);
    }
    let invalid = ws.command("app", &["tree", "--json"]);
    assert!(!invalid.status.success() && invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("--native"));
    ws.run("app", &["sync", "--native", "--offline"]);
    assert_ne!(ws.snapshot("app"), before);
}

#[test]
fn inline_work_in_a_virtual_root_does_not_choose_or_sync_a_member() {
    let ws = Workspace::new();
    ws.run("", &["new", "suite", "--workspace"]);
    ws.run("suite", &["new", "packages/app", "--python"]);
    ws.write("suite/demo.u", "print(17)\n");
    assert_eq!(ws.run("suite", &["run", "demo.u"]), "17\n");
    assert_eq!(ws.run("suite", &["run", "-c", "print(5)"]), "5\n");
    ws.run("suite", &["check", "demo.u"]);
    assert!(!ws.path("suite/packages/app/.venv").exists());
    assert!(!ws.path("suite/.u").exists());
}

#[test]
fn command_help_is_available_before_initializing_a_project() {
    let ws = Workspace::new();
    for action in [
        "add", "remove", "sync", "tree", "lock", "build", "cache", "version",
    ] {
        let output = ws.run("", &[action, "--native", "--help"]);
        assert!(output.contains("Usage:"), "{action}: {output}");
    }
    assert!(!ws.path("u.toml").exists());
    assert!(!ws.path(".u").exists());
}

#[test]
fn an_explicit_name_separates_a_sibling_library_path_from_its_identity() {
    let ws = Workspace::new();
    ws.run("", &["new", "demo"]);
    ws.reject("demo", &["new", "../sibling"]);
    assert!(!ws.path("sibling").exists());
    ws.run("demo", &["new", "../sibling", "--name", "sibling", "--lib"]);
    ws.run("demo", &["add", "--path", "../sibling"]);
    assert_eq!(
        ws.run(
            "demo",
            &["run", "-c", "use sibling\nprint(sibling.add(40,2))"]
        ),
        "42\n"
    );
    ws.run("demo", &["remove", "sibling"]);
    assert!(ws.manifest("demo").dependencies.is_empty());
}

#[test]
fn warm_launch_rechecks_changed_sources_and_repairs_a_missing_install() {
    let ws = Workspace::new();
    ws.release("calc", "1.0.0", "", "pub let result = 42\n");
    ws.run("", &["new", "main"]);
    ws.run("main", &["add", "--native", "calc"]);
    ws.write("main/src/main.u", "use calc\nprint(calc.result)\n");
    let pin = ws
        .lock("main")
        .managed("calc")
        .unwrap()
        .source
        .checksum()
        .unwrap()
        .to_owned();
    let dir = ws.path("main/.u/packages").join(&pin);
    let lock = ws.read("main/u.lock");
    let verification = ws.read("main/.u/verified-v1");
    assert_eq!(ws.run("main", &["run"]), "42\n");
    assert_eq!(ws.read("main/.u/verified-v1"), verification);
    let source = dir.join("src/lib.u");
    fs::write(&source, "pub let result = 1234\n").unwrap();
    for args in [&["run"][..], &["run", "--locked"], &["sync", "--check"]] {
        let error = ws.reject("main", args);
        assert!(error.contains("checksum"), "{error}");
    }
    fs::rename(&dir, ws.path("inspection")).unwrap();
    fs::rename(ws.path("registry"), ws.path("disconnected")).unwrap();
    ws.run("main", &["sync", "--offline", "--locked"]);
    assert_eq!(ws.read("main/u.lock"), lock);
    assert_eq!(ws.run("main", &["run"]), "42\n");
    assert_eq!(fs::read_to_string(source).unwrap(), "pub let result = 42\n");
}

#[test]
fn library_info_and_run_explain_the_conventional_entry_point() {
    let ws = Workspace::new();
    ws.run("", &["new", "--lib", "math-kit"]);
    let data: serde_json::Value =
        serde_json::from_str(&ws.run("math-kit", &["info", "--json"])).unwrap();
    assert_eq!(data["project"]["kind"], "library");
    assert_eq!(data["project"]["entryExists"], true);
    assert_eq!(data["project"]["version"], "0.1.0");
    assert!(ws.reject("math-kit", &["run"]).contains("library"));
}

#[test]
fn sibling_projects_share_a_relative_registry_index_after_disconnect() {
    let ws = Workspace::new();
    ws.release("kit", "1.2.0", "", "pub let value = 42\n");
    for app in ["first", "sibling", "absolute"] {
        ws.run("", &["new", app]);
    }
    let relative = [
        "add",
        "--native",
        "--offline",
        "kit",
        "--registry",
        "../registry",
    ];
    ws.run("first", &relative);
    fs::rename(ws.path("registry"), ws.path("disconnected")).unwrap();

    ws.run("sibling", &relative);
    ws.run("absolute", &["add", "--native", "--offline", "kit"]);
    for app in ["sibling", "absolute"] {
        assert_eq!(ws.selected(app, "kit"), "1.2.0");
        assert_eq!(
            ws.run(app, &["run", "--frozen", "-c", "use kit\nprint(kit.value)"]),
            "42\n"
        );
    }
}

#[test]
fn a_locked_registry_download_seeds_discovery_and_an_install_can_refill_the_cache() {
    let ws = Workspace::new();
    ws.release("tensor", "1.0.0", "", "pub let value = 1\n");
    ws.run("", &["new", "app"]);
    ws.run("app", &["add", "--native", "tensor"]);
    ws.clone_metadata("app", "clone");
    fs::rename(ws.path("cache"), ws.path("initial-cache")).unwrap();
    ws.run("clone", &["sync", "--locked"]);
    fs::rename(ws.path("registry"), ws.path("hidden")).unwrap();
    ws.run("", &["new", "next"]);
    ws.run("next", &["add", "--native", "--offline", "tensor"]);
    assert_eq!(ws.selected("next", "tensor"), "1.0.0");

    fs::rename(ws.path("cache"), ws.path("second-cache")).unwrap();
    ws.run("clone", &["sync", "--locked", "--offline"]);
    assert!(
        ws.run("clone", &["cache", "--native", "verify"])
            .contains("1 U archive")
    );
    ws.clone_metadata("clone", "other");
    ws.run("other", &["sync", "--locked", "--offline"]);
    // An install or a content hash alone cannot prove registry ownership.
    ws.run("", &["new", "fresh"]);
    ws.reject("fresh", &["add", "--native", "--offline", "tensor"]);
}

#[test]
fn locked_fetch_detects_a_stale_manifest_before_attempting_source_access() {
    let ws = Workspace::new();
    ws.release("tensor", "1.0.0", "", "pub let value = 1\n");
    ws.run("", &["new", "app"]);
    ws.run("app", &["add", "--native", "tensor"]);
    ws.clone_metadata("app", "clone");
    fs::rename(ws.path("cache"), ws.path("initial-cache")).unwrap();
    fs::rename(ws.path("registry"), ws.path("hidden")).unwrap();
    let text = ws.read("clone/u.toml").replace("0.1.0", "1.0.0");
    ws.write("clone/u.toml", &text);
    for action in ["sync", "fetch", "vendor"] {
        let err = ws.reject("clone", &[action, "--locked", "--offline"]);
        assert!(err.contains("out of date"), "{err}");
    }
    assert!(!ws.path("cache").exists());
}

#[test]
fn concurrent_projects_fill_one_cold_cache_and_a_busy_project_is_unchanged() {
    let ws = Workspace::new();
    ws.release("shared", "1.0.0", "", "pub let value = 42\n");
    let projects: Vec<_> = (0..6).map(|i| format!("app{i}")).collect();
    for app in &projects {
        ws.run("", &["new", app]);
    }
    let start = std::sync::Barrier::new(projects.len());
    std::thread::scope(|threads| {
        for app in &projects {
            threads.spawn(|| {
                start.wait();
                ws.run(app, &["add", "--native", "shared"]);
            });
        }
    });
    assert_eq!(
        fs::read_dir(ws.path("cache/archives-v1")).unwrap().count(),
        1
    );
    assert!(
        ws.run("app0", &["cache", "--native", "verify"])
            .contains("1 U archive")
    );
    for app in &projects {
        ws.run(app, &["sync", "--check", "--offline", "--locked"]);
    }

    let before = ws.snapshot("app0");
    let guard = fs::File::options()
        .read(true)
        .write(true)
        .open(ws.path("app0/.u/manager.lock"))
        .unwrap();
    guard.lock().unwrap();
    let message = ws.reject("app0", &["remove", "--native", "shared"]);
    assert!(message.contains("another package command"), "{message}");
    assert_eq!(ws.snapshot("app0"), before);
    drop(guard);
    ws.run("app0", &["remove", "--native", "shared"]);
    ws.run("app1", &["sync", "--check", "--offline", "--locked"]);
}
