//! Fetch must warm a cold cache without installing into the project.
use super::{available, cache_fixture_index, cli, run, success};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn command(app: &Path) -> Command {
    let root = app.parent().unwrap();
    let mut cmd = cli(app);
    cmd.env("UV_CACHE_DIR", root.join("shared-cache"))
        .env("UV_LINK_MODE", "hardlink")
        .env("ULANG_CACHE_DIR", root.join("native-cache"))
        .env_remove("UV_NO_CACHE");
    cmd
}

fn locked_project(root: &Path) -> PathBuf {
    let url = cache_fixture_index(root);
    run(root, &["new", "app"]);
    let app = root.join("app");
    // Keep wheel metadata read during resolution out of the cache under test.
    success(
        command(&app)
            .env("UV_CACHE_DIR", root.join("resolver-cache"))
            .args([
                "add",
                "--no-sync",
                "--offline",
                "--index",
                &format!("local={url}"),
                "fixture-cache-u@1.0.0",
            ])
            .output()
            .unwrap(),
    );
    assert!(!app.join(".venv").exists());
    assert!(!root.join("shared-cache").exists());
    app
}

fn metadata(app: &Path) -> [Vec<u8>; 4] {
    ["u.toml", "u.lock", "pyproject.toml", "uv.lock"].map(|file| fs::read(app.join(file)).unwrap())
}

// Find the unpacked wheel by its contents, independent of uv's cache version.
fn cached_module(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        let ty = entry.file_type().unwrap();
        if ty.is_dir() {
            cached_module(&path)
        } else {
            (ty.is_file() && path.ends_with("fixture_cache_u/__init__.py")).then_some(path)
        }
    })
}

#[test]
fn mixed_fetch_prepares_the_wheel_reused_by_a_locked_offline_sync() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = locked_project(root);
    run(root, &["new", "--lib", "local-tools"]);
    run(
        &app,
        &["add", "--path", "../local-tools", "--no-sync", "--offline"],
    );
    let before = metadata(&app);
    let unrelated = root.join("unrelated");
    success(
        command(&app)
            .env("VIRTUAL_ENV", &unrelated)
            .env("UV_PROJECT_ENVIRONMENT", &unrelated)
            .args(["fetch", "--offline"])
            .output()
            .unwrap(),
    );
    assert_eq!(metadata(&app), before);
    assert!(!app.join(".venv").exists());
    assert!(!app.join(".u/installed").exists());
    assert!(!unrelated.exists());
    let cached = cached_module(&root.join("shared-cache")).expect("fetch did not cache the wheel");
    assert_eq!(fs::read_to_string(&cached).unwrap(), "value = 42\n");

    success(
        command(&app)
            .args(["sync", "--locked", "--offline"])
            .output()
            .unwrap(),
    );
    assert_eq!(metadata(&app), before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let installed = app.join(format!(
            ".venv/lib/python{}/site-packages/fixture_cache_u/__init__.py",
            u_python::linked_version()
        ));
        assert_eq!(
            installed.metadata().unwrap().ino(),
            cached.metadata().unwrap().ino()
        );
    }
    assert_eq!(
        run(
            &app,
            &[
                "run",
                "--no-sync",
                "-c",
                "use local_tools; use fixture_cache_u; print(local_tools.add(40, 2)); print(fixture_cache_u.value)"
            ]
        ),
        "42\n42\n"
    );
}

#[test]
fn python_fetch_uses_the_selected_cache_and_leaves_an_incompatible_venv_alone() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let app = locked_project(tmp.path());
    fs::write(app.join("u.lock"), "invalid native lock").unwrap();
    let before = metadata(&app);
    let venv = app.join(".venv");
    fs::create_dir(&venv).unwrap();
    fs::write(venv.join("pyvenv.cfg"), "version = 3.9.0\n").unwrap();
    let cache = tmp.path().join("explicit cache");
    success(
        command(&app)
            .args([
                "fetch",
                "--python-only",
                "--locked",
                "--offline",
                "--cache-dir",
            ])
            .arg(&cache)
            .output()
            .unwrap(),
    );
    assert!(cached_module(&cache).is_some());
    assert!(cached_module(&tmp.path().join("shared-cache")).is_none());
    assert_eq!(metadata(&app), before);
    assert_eq!(fs::read_dir(&venv).unwrap().count(), 1);
    assert_eq!(
        fs::read_to_string(venv.join("pyvenv.cfg")).unwrap(),
        "version = 3.9.0\n"
    );
}

#[test]
fn fetch_requires_an_existing_lock_and_a_persistent_cache() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    run(root, &["new", "--python", "empty"]);
    let empty = root.join("empty");
    for args in [
        &["fetch"][..],
        &["fetch", "--locked"],
        &["fetch", "--frozen"],
    ] {
        let result = command(&empty).args(args).output().unwrap();
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains("uv.lock"),
            "{result:?}"
        );
        assert!(!empty.join("uv.lock").exists());
        assert!(!empty.join(".venv").exists());
    }

    let app = locked_project(root);
    let before = metadata(&app);
    for flag in ["--no-cache", "-n", "UV_NO_CACHE", "UV_NO_INSTALL_LOCAL"] {
        let mut cmd = command(&app);
        cmd.args(["fetch", "--offline"]);
        if flag.starts_with('-') {
            cmd.arg(flag);
        } else {
            cmd.env(flag, "1");
        }
        let result = cmd.output().unwrap();
        assert!(!result.status.success(), "{result:?}");
        assert_eq!(metadata(&app), before);
    }
    let manifest = app.join("pyproject.toml");
    let current = fs::read_to_string(&manifest).unwrap();
    let stale = current.replace("version = \"0.1.0\"", "version = \"1.0.0\"");
    assert_ne!(stale, current);
    fs::write(&manifest, stale).unwrap();
    let stale = metadata(&app);
    for args in [
        &["fetch", "--offline"][..],
        &["fetch", "--offline", "--locked"],
    ] {
        let result = command(&app).args(args).output().unwrap();
        assert!(!result.status.success(), "{result:?}");
        assert_eq!(metadata(&app), stale);
    }
    assert!(cached_module(&root.join("shared-cache")).is_none());
    success(command(&app).args(["fetch", "--frozen"]).output().unwrap());
    assert!(cached_module(&root.join("shared-cache")).is_some());
    assert_eq!(metadata(&app), stale);
    assert!(!app.join(".venv").exists());
}
