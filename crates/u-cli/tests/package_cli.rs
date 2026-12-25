//! Exercise the real argument parser and both package backends without using
//! the network, the user's Python environment, or the default registry/cache.
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::TempDir;
use u_project::package::Lock;

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn path(&self, file: &str) -> PathBuf {
        self.0.path().join(file)
    }

    fn command(&self, dir: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ulang"))
            .args(args)
            .current_dir(self.path(dir))
            .env("ULANG_REGISTRY", self.path("registry"))
            .env("ULANG_CACHE_DIR", self.path("cache"))
            .env("ULANG_UV", self.path("test-uv"))
            .env("UV_CACHE_DIR", self.path("uv-cache"))
            .env("UV_OFFLINE", "1")
            .env("UV_PYTHON_DOWNLOADS", "never")
            .env_remove("UV_NO_CACHE")
            .env("NO_COLOR", "1")
            .env_remove("VIRTUAL_ENV")
            .env_remove("ULANG_PYTHON_ENV")
            .env_remove("ULANG_EPHEMERAL")
            .env_remove("ULANG_WORKSPACE_ROOT")
            .output()
            .unwrap()
    }

    fn run(&self, dir: &str, args: &[&str]) -> String {
        let out = self.command(dir, args);
        assert!(out.status.success(), "ulang {args:?} in {dir}: {out:?}");
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
    }

    fn reject(&self, dir: &str, args: &[&str]) {
        let out = self.command(dir, args);
        assert!(!out.status.success(), "ulang {args:?} in {dir}: {out:?}");
        assert!(out.stdout.is_empty(), "unexpected partial output: {out:?}");
        assert!(!out.stderr.is_empty(), "missing diagnostic: {out:?}");
    }

    fn mixed() -> Self {
        let ws = Self::new();
        ws.run("", &["new", "app", "--python"]);
        for name in ["kit", "extra"] {
            ws.run("", &["new", name, "--lib"]);
            ws.run(name, &["publish"]);
            ws.run("app", &["add", "--registry", "../registry", name]);
            ws.run(name, &["version", "patch"]);
            ws.run(name, &["publish"]);
        }
        ws
    }

    fn versions(&self) -> [String; 2] {
        let path = self.path("app/u.lock");
        let lock = Lock::parse(&path, &fs::read_to_string(&path).unwrap()).unwrap();
        ["kit", "extra"].map(|name| lock.managed(name).unwrap().version.clone().unwrap())
    }

    #[cfg(unix)]
    fn stub(&self, code: u8) {
        use std::os::unix::fs::PermissionsExt;
        let uv = self.path("test-uv");
        // Echo arguments one per line so joins, splits and ordering are observable.
        fs::write(
            &uv,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\"\nexit {code}\n"),
        )
        .unwrap();
        fs::set_permissions(uv, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[test]
fn help_and_aliases_work_outside_a_project() {
    let ws = Fixture::new();
    for (command, hint) in [
        ("add", "PyPI"),
        ("install", "--registry"),
        ("rm", "remove"),
        ("upgrade", "--upgrade-package"),
        ("sync", "--locked"),
        ("fetch", "--python-only"),
        ("package", "--out-dir"),
    ] {
        let help = ws.run("", &[command, "--native", "--help"]);
        assert!(help.contains(hint), "{help}");
    }
    assert_eq!(fs::read_dir(ws.0.path()).unwrap().count(), 0);
}

#[test]
fn conflicting_flags_fail_before_bootstrapping_or_editing() {
    let ws = Fixture::new();
    ws.run("", &["new", "app"]);
    let before = fs::read(ws.path("app/u.toml")).unwrap();
    for args in [
        &["add", "n", "--native", "--python-only"][..],
        &["add", "--pypi", "--path", "."],
        &["add", "n", "--native", "--json"],
        &["add", "n", "--dry-run"],
        &["lock", "--check", "--dry-run"],
        &["lock", "--check-exists", "--upgrade"],
        &["sync", "--locked", "--frozen"],
        &["sync", "--no-sync"],
        &["update", "--locked"],
        &["tree", "--manifest-path=u.toml", "--project", "."],
        &["list", "--native", "--invert"],
        &["search", "--project=."],
        &["fetch", "--python-only"],
    ] {
        ws.reject("app", args);
    }
    assert_eq!(fs::read(ws.path("app/u.toml")).unwrap(), before);
    for path in ["app/pyproject.toml", "app/.venv", "app/.u"] {
        assert!(!ws.path(path).exists(), "unexpected {path}");
    }
}

#[test]
fn fetch_validates_both_backends_before_touching_project_or_caches() {
    let ws = Fixture::new();
    ws.run("", &["new", "app", "--python"]);
    let missing = ws.command("app", &["fetch", "--offline"]);
    assert!(
        !missing.status.success() && String::from_utf8_lossy(&missing.stderr).contains("uv.lock")
    );
    fs::write(ws.path("app/uv.lock"), "version = 1\n").unwrap();
    for args in [
        &["fetch", "--dry-run"][..],
        &["fetch", "--check"],
        &["fetch", "--no-cache"],
        &["fetch", "-n"],
        &["fetch", "--cache-dir"],
        &["fetch", "--upgrade"],
        &["fetch", "--locked", "--frozen"],
        &["fetch", "--native", "--group", "docs"],
        &["fetch", "--pypi", "--registry", "../registry"],
        &["fetch", "--extra=cpu", "--all-extras"],
        &["fetch", "--group", "--offline"],
        &["fetch", "--only-group="],
        &["fetch", "--unsupported"],
    ] {
        ws.reject("app", args);
    }
    for path in ["app/.u", "app/.venv", "uv-cache", "cache"] {
        assert!(!ws.path(path).exists(), "unexpected {path}");
    }
    fs::rename(ws.path("app/uv.lock"), ws.path("saved.lock")).unwrap();
    ws.run("app", &["fetch", "--native", "--frozen"]);
    ws.run("app", &["fetch", "--u", "--locked", "--offline"]);
}

#[cfg(unix)]
#[test]
fn mixed_fetch_splits_source_options_and_honors_both_ecosystem_selectors() {
    let ws = Fixture::mixed();
    ws.stub(0);
    fs::write(ws.path("app/uv.lock"), "version = 1\n").unwrap();
    let snapshot = || {
        [
            "u.toml",
            "u.lock",
            "uv.lock",
            "pyproject.toml",
            ".u/installed",
        ]
        .map(|path| fs::read(ws.path("app").join(path)).unwrap())
    };
    let before = snapshot();
    let argv = ws.run(
        "app",
        &[
            "fetch",
            "--registry",
            "../registry",
            "--offline",
            "--group=docs",
            "--extra",
            "cpu",
            "--cache-dir",
            "../uv-cache",
        ],
    );
    assert!(
        argv.starts_with("sync\n") && argv.contains("--no-install-project"),
        "{argv}"
    );
    assert!(
        argv.contains("--offline\n") && argv.contains("--locked\n"),
        "{argv}"
    );
    assert!(
        argv.contains("--group=docs\n") && argv.contains("--extra\ncpu\n"),
        "{argv}"
    );
    assert!(
        argv.contains("--cache-dir\n../uv-cache\n") && !argv.contains("registry"),
        "{argv}"
    );
    assert_eq!(ws.run("app", &["fetch", "--native", "--offline"]), "");
    assert_eq!(snapshot(), before);
    fs::rename(ws.path("app/u.lock"), ws.path("saved.lock")).unwrap();
    ws.reject("app", &["fetch", "--offline"]);
    for selector in ["--python-only", "--pypi"] {
        let argv = ws.run("", &["fetch", "--project=app", selector, "--frozen", "-q"]);
        assert!(
            argv.starts_with("sync\n") && argv.contains("--frozen\n"),
            "{argv}"
        );
        assert!(
            argv.contains("--offline\n") && !argv.contains("--locked\n"),
            "{argv}"
        );
        assert!(!argv.contains(selector), "{argv}");
    }
    assert!(!ws.path("app/.venv").exists());
    assert!(!ws.path("app/u.lock").exists());
}

#[test]
fn check_exists_honors_the_project_and_never_relocks_a_stale_manifest() {
    let ws = Fixture::new();
    ws.run("", &["new", "app"]);
    let lock = ws.path("app/u.lock");
    let before = fs::read(&lock).unwrap();
    fs::write(
        ws.path("app/u.toml"),
        "[package]\nname = 'app'\nversion = '0.2.0'\n",
    )
    .unwrap();
    ws.run("", &["lock", "--check-exists", "--project=app"]);
    ws.reject("", &["lock", "--locked", "--manifest-path", "app/u.toml"]);
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert!(!ws.path("app/.u").exists());
    fs::rename(&lock, ws.path("old.lock")).unwrap();
    ws.reject("", &["lock", "--project", "app", "--check-exists"]);
    assert!(!lock.exists());
}

#[test]
fn cargo_package_selector_limits_the_native_upgrade_in_a_mixed_project() {
    let ws = Fixture::mixed();
    assert_eq!(ws.versions(), ["0.1.0", "0.1.0"]);
    ws.reject("app", &["update", "-p", "kit", "-Pextra"]);
    ws.reject(
        "app",
        &["update", "--package=kit", "--upgrade-package=extra"],
    );
    ws.reject("app", &["update", "-U", "-p", "kit"]);
    assert_eq!(ws.versions(), ["0.1.0", "0.1.0"]);
    ws.run("", &["update", "-p", "kit", "--project", "app"]);
    assert_eq!(ws.versions(), ["0.1.1", "0.1.0"]);
    ws.run("app", &["upgrade", "--native", "-pkit"]);
    assert_eq!(ws.versions(), ["0.1.1", "0.1.0"]);
    ws.run("app", &["update", "--package=extra"]);
    assert_eq!(ws.versions(), ["0.1.1", "0.1.1"]);
}

#[cfg(unix)]
#[test]
fn bare_names_select_pypi_and_uv_receives_the_selected_project() {
    let ws = Fixture::new();
    ws.stub(0);
    ws.run("", &["new", "app"]);
    let before = fs::read(ws.path("app/u.toml")).unwrap();
    let argv = ws.run(
        "",
        &[
            "install",
            "torch",
            "numpy@2.3.1",
            "--project=app",
            "--no-sync",
        ],
    );
    assert_eq!(
        argv.lines().collect::<Vec<_>>(),
        [
            "add",
            "--project",
            ws.path("app").canonicalize().unwrap().to_str().unwrap(),
            "torch",
            "numpy==2.3.1",
            "--no-sync"
        ]
    );
    assert!(ws.path("app/pyproject.toml").is_file());
    assert_eq!(fs::read(ws.path("app/u.toml")).unwrap(), before);
    let argv = ws.run("app", &["uninstall", "--pypi", "torch", "--no-sync"]);
    assert!(
        argv.starts_with("remove\n") && argv.ends_with("\ntorch\n--no-sync\n"),
        "{argv}"
    );
}

#[cfg(unix)]
#[test]
fn targeted_uv_upgrades_do_not_upgrade_the_native_graph() {
    let ws = Fixture::mixed();
    ws.stub(0);
    for args in [
        &["numpy"][..],
        &["-p", "numpy"],
        &["--package=numpy"],
        &["--upgrade-package=numpy"],
        &["--upgrade-package", "numpy"],
        &["-P", "numpy"],
        &["-Pnumpy"],
        &["--upgrade-group=dev"],
    ] {
        let mut command = vec!["update"];
        command.extend(args);
        let argv = ws.run("app", &command);
        assert!(argv.starts_with("sync\n"), "{argv}");
        assert!(!argv.lines().any(|arg| arg == "--upgrade"), "{argv}");
        assert_eq!(ws.versions(), ["0.1.0", "0.1.0"]);
    }
    assert!(
        ws.run("app", &["tree", "-p", "kit"])
            .starts_with("kit v0.1.0")
    );
    assert!(
        ws.run("app", &["tree", "-p", "numpy"])
            .contains("--package\nnumpy")
    );
    assert!(
        ws.run("app", &["tree", "--python-only", "-p", "kit"])
            .starts_with("tree\n")
    );
    ws.reject("app", &["tree", "-p", "kit", "-p", "numpy"]);
    ws.reject("app", &["update", "-p", "kit", "--package=numpy"]);
    let before = fs::read(ws.path("app/.u/installed")).unwrap();
    let argv = ws.run("app", &["update", "--no-sync", "--offline"]);
    assert!(
        argv.starts_with("lock\n") && argv.contains("\n--upgrade\n"),
        "{argv}"
    );
    assert!(!argv.contains("--no-sync"), "{argv}");
    assert_eq!(ws.versions(), ["0.1.1", "0.1.1"]);
    assert_eq!(fs::read(ws.path("app/.u/installed")).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn failed_uv_update_does_not_commit_native_metadata() {
    let ws = Fixture::mixed();
    ws.stub(42);
    let out = ws.command("app", &["update", "--no-sync"]);
    assert_eq!(out.status.code(), Some(42), "{out:?}");
    assert_eq!(ws.versions(), ["0.1.0", "0.1.0"]);
}

#[cfg(unix)]
#[test]
fn json_output_has_a_single_producer() {
    let ws = Fixture::mixed();
    ws.stub(0);
    ws.reject("app", &["tree", "--json"]);
    ws.reject("app", &["list", "--json"]);
    let text = ws.run("app", &["tree", "--u", "--json"]);
    serde_json::from_str::<serde_json::Value>(&text).unwrap();
    let argv = ws.run("app", &["tree", "--python-only", "--json"]);
    assert!(
        argv.starts_with("tree\n") && argv.contains("--format=json"),
        "{argv}"
    );
    let argv = ws.run("app", &["tree", "--format", "json"]);
    assert!(
        argv.starts_with("tree\n") && argv.contains("--format\njson"),
        "{argv}"
    );
}

#[cfg(unix)]
#[test]
fn cargo_selectors_target_uv_in_a_python_only_project() {
    let ws = Fixture::new();
    ws.run("", &["new", "app", "--python"]);
    ws.stub(0);
    for args in [
        &["update", "-p", "numpy"][..],
        &["update", "-pnumpy", "--no-sync"],
        &["update", "--package=numpy"],
        &["update", "--package", "numpy", "--no-sync"],
    ] {
        let argv = ws.run("app", args);
        let command = if args.contains(&"--no-sync") {
            "lock\n"
        } else {
            "sync\n"
        };
        assert!(argv.starts_with(command), "{argv}");
        assert!(
            argv.contains("--upgrade-package\nnumpy\n")
                || argv.contains("--upgrade-package=numpy\n"),
            "{argv}"
        );
        assert!(!argv.lines().any(|arg| arg == "--upgrade"), "{argv}");
    }
    let argv = ws.run("app", &["tree", "-p", "numpy", "-d1"]);
    assert!(argv.contains("--package\nnumpy\n--depth=1\n"), "{argv}");
    ws.reject("app", &["update", "--native", "-p", "numpy"]);
}

#[cfg(unix)]
#[test]
fn lock_only_update_explains_group_and_extra_scope() {
    let ws = Fixture::new();
    ws.run("", &["new", "app", "--python"]);
    ws.stub(0);
    for flag in [
        "--extra=cpu",
        "--group=tests",
        "--no-default-groups",
        "--all-extras",
    ] {
        let out = ws.command("app", &["update", "--no-sync", flag]);
        assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("all groups"),
            "{out:?}"
        );
    }
    let argv = ws.run("app", &["update", "--no-sync", "--upgrade-group=tools"]);
    assert!(
        argv.starts_with("lock\n") && argv.contains("--upgrade-group=tools"),
        "{argv}"
    );
}

#[test]
fn mixed_views_validate_options_before_output() {
    let ws = Fixture::mixed();
    ws.reject("app", &["tree", "--unsupported"]);
    ws.reject("app", &["tree", "--native", "--json", "-p", "unknown"]);
    ws.reject("app", &["lock", "--locked", "--dry-run"]);
    ws.reject("app", &["version", "--exact"]);
    ws.reject("app", &["version", "--upgrade"]);
    let root = ws.run("app", &["tree", "--native", "-d0"]);
    assert!(root.contains("app") && !root.contains("kit"), "{root}");
}

#[test]
fn native_tree_supports_package_aliases_reverse_edges_and_depth_in_json() {
    let ws = Fixture::new();
    ws.run("", &["new", "app"]);
    ws.run("", &["new", "kit", "--lib"]);
    ws.run("", &["new", "addon", "--lib"]);
    ws.run("app", &["add", "--path", "../kit", "--name", "local"]);
    ws.run("app", &["add", "--path", "../addon"]);
    let focused = ws.run("app", &["tree", "-plocal"]);
    assert!(
        focused.contains("kit") && !focused.contains("app"),
        "{focused}"
    );
    let packages = |args: &[&str]| {
        let text = ws.run("app", args);
        let graph: serde_json::Value = serde_json::from_str(&text).unwrap();
        graph["package"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        packages(&["tree", "--native", "-p", "kit", "--json", "--invert", "-d1"]),
        ["kit", "app"]
    );
    assert_eq!(
        packages(&["tree", "--package=local", "--json", "--invert", "--depth=0"]),
        ["kit"]
    );
    let mut repeated = packages(&[
        "tree",
        "-plocal",
        "--package",
        "addon",
        "--package=kit",
        "--json",
    ]);
    repeated.sort();
    assert_eq!(repeated, ["addon", "kit"]);
}
