//! Offline end-to-end checks with real wheels built by uv's native backend.

use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};

#[cfg(feature = "python")]
#[path = "uv_packages/fetch.rs"]
mod fetch;

fn available() -> bool {
    let uv = env::var_os("ULANG_UV").unwrap_or_else(|| "uv".into());
    match Command::new(uv).arg("--version").output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Skipping uv integration test because uv is unavailable");
            false
        }
        result => {
            assert!(result.unwrap().status.success());
            true
        }
    }
}

fn cli(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ulang"));
    command
        .current_dir(dir)
        .env("UV_OFFLINE", "1")
        .env("UV_PYTHON_DOWNLOADS", "never")
        .env("NO_COLOR", "1")
        .env_remove("UV_PROJECT")
        .env_remove("UV_PROJECT_ENVIRONMENT")
        .env_remove("UV_PYTHON")
        .env_remove("ULANG_EPHEMERAL")
        .env_remove("ULANG_PYTHON_ENV")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("ULANG_WORKSPACE_ROOT")
        .env_remove("PYTHONPATH")
        .env_remove("VIRTUAL_ENV");
    command
}

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .replace("\r\n", "\n")
}

fn run(dir: &Path, args: &[&str]) -> String {
    success(cli(dir).args(args).output().unwrap())
}

#[cfg(feature = "python")]
fn wheel(root: &Path, module: &str, value: i32) -> String {
    let package = root.join(module);
    let source = package.join("src").join(module);
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("__init__.py"), format!("value = {value}\n")).unwrap();
    fs::write(
        package.join("pyproject.toml"),
        format!(
            r#"[project]
name = "{module}"
version = "1.0.0"

[build-system]
requires = ["uv_build>=0.8,<1"]
build-backend = "uv_build"
"#
        ),
    )
    .unwrap();
    run(
        &package,
        &[
            "uv",
            "build",
            "--offline",
            "--wheel",
            "--out-dir",
            "../wheels",
        ],
    );
    format!("{module}-1.0.0-py3-none-any.whl")
}

#[test]
#[cfg(feature = "python")]
fn uv_project_lifecycle_and_ephemeral_imports() {
    if !available() {
        return;
    }
    let tmp = tempfile::Builder::new()
        .prefix("u packages ")
        .tempdir()
        .unwrap();
    let root = tmp.path();
    let base = wheel(root, "fixture_base_u", 40);
    let extra = wheel(root, "fixture_extra_u", 2);
    run(root, &["new", "sample"]);
    let app = root.join("sample");
    let other = root.join("unrelated");
    success(
        cli(&app.join("src"))
            .env("VIRTUAL_ENV", &other)
            .env("UV_PROJECT_ENVIRONMENT", &other)
            .env("UV_PROJECT", &other)
            .env("UV_PYTHON", "3.8")
            .args(["add", "--offline", &format!("../../wheels/{base}")])
            .output()
            .unwrap(),
    );
    assert!(!other.exists());
    for path in [
        "pyproject.toml",
        "uv.lock",
        ".venv/.ulang-managed",
        ".venv/.ulang-updated",
    ] {
        assert!(app.join(path).is_file(), "missing {path}");
    }
    run(&app, &["lock", "--offline", "--check"]);
    run(&app, &["sync", "--offline", "--locked"]);
    run(&app, &["sync", "--offline", "--frozen"]);
    run(&app, &["update", "--offline", "fixture-base-u"]);
    run(&app, &["check-env", "--offline"]);
    let version = u_python::linked_version();
    run(&app, &["check-env", "--offline", &format!("-p{version}")]);
    assert!(run(&app, &["list", "--python", &version]).contains("fixture-base-u"));
    assert!(run(&app, &["tree", "--offline"]).contains("fixture-base-u"));
    run(&app, &["export", "--offline", "-o", "requirements.txt"]);
    assert!(
        fs::read_to_string(app.join("requirements.txt"))
            .unwrap()
            .contains(&base)
    );

    let lock = fs::read(app.join("uv.lock")).unwrap();
    let project = fs::read(app.join("pyproject.toml")).unwrap();
    let failed = cli(&app)
        .args(["add", "--offline", "missing-package-for-u-test==99.999"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let code = "use fixture_base_u\nuse fixture_extra_u\nprint(fixture_base_u.value + fixture_extra_u.value)";
    let result = run(
        &app,
        &[
            "run",
            "--offline",
            "--with",
            &format!("../wheels/{extra}"),
            "-c",
            code,
        ],
    );
    assert_eq!(result.trim(), "42");
    assert_eq!(fs::read(app.join("uv.lock")).unwrap(), lock);
    assert_eq!(fs::read(app.join("pyproject.toml")).unwrap(), project);
    let packages = run(&app, &["list", "--format", "json"]);
    assert!(
        packages.contains("fixture-base-u") && !packages.contains("fixture-extra-u"),
        "{packages}"
    );
    run(&app, &["remove", "--offline", "fixture-base-u"]);
    assert!(!run(&app, &["list"]).contains("fixture-base-u"));
}

#[test]
#[cfg(feature = "python")]
fn unowned_environments_require_explicit_pruning() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let base = wheel(root, "fixture_base_u", 40);
    let extra = wheel(root, "fixture_extra_u", 2);
    run(root, &["new", "sample"]);
    let app = root.join("sample");
    let version = u_python::linked_version();
    run(
        &app,
        &["uv", "venv", "--offline", "--python", &version, ".venv"],
    );
    let executable = u_project::environment_interpreter(&app.join(".venv"));
    run(
        &app,
        &[
            "uv",
            "pip",
            "install",
            "--offline",
            "--python",
            executable.to_str().unwrap(),
            &format!("../wheels/{extra}"),
        ],
    );
    run(&app, &["add", "--offline", &format!("../wheels/{base}")]);
    run(&app, &["sync", "--offline"]);
    run(&app, &["remove", "--offline", "fixture-base-u"]);
    assert!(run(&app, &["list"]).contains("fixture-extra-u"));
    assert!(!app.join(".venv/.ulang-managed").exists());
    run(&app, &["sync", "--offline", "--exact"]);
    assert!(!run(&app, &["list"]).contains("fixture-extra-u"));
}

#[test]
fn missing_uv_does_not_overwrite_or_leave_project_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    run(root, &["new", "sample"]);
    let app = root.join("sample");
    let project = app.join("pyproject.toml");
    for original in [
        None,
        Some("[project]\nname = \"demo\"\nversion = \"1.0\"\n"),
    ] {
        if let Some(contents) = original {
            fs::write(&project, contents).unwrap();
        }
        let output = cli(&app)
            .env("ULANG_UV", root.join("missing-uv"))
            .args(["add", "--offline", "torch"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Install uv"),
            "{output:?}"
        );
        assert_eq!(fs::read_to_string(&project).ok().as_deref(), original);
        assert!(!app.join("uv.lock").exists());
        assert!(!app.join(".venv").exists());
    }
}

#[test]
#[cfg(feature = "python")]
fn failed_first_resolution_then_successful_retry_retains_environment_ownership() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let wheel_name = wheel(root, "fixture_retry_u", 42);
    fs::write(
        root.join("test requirements.txt"),
        format!("# local fixture\n../wheels/{wheel_name}\n"),
    )
    .unwrap();
    run(root, &["new", "retry"]);
    let app = root.join("retry");
    let failed = cli(&app)
        .args(["add", "--offline", "--no-index", "missing-from-local-index"])
        .output()
        .unwrap();
    assert!(!failed.status.success(), "{failed:?}");
    assert!(!app.join("pyproject.toml").exists());
    assert!(!app.join("uv.lock").exists());
    if app.join(".venv").exists() {
        // uv 0.13 creates the environment before solving the dependency graph.
        assert!(app.join(".venv/.ulang-managed").exists());
        assert!(!app.join(".venv/.ulang-updated").exists());
    }
    run(
        &app,
        &["add", "--offline", "-r", "../test requirements.txt"],
    );
    assert!(run(&app, &["list"]).contains("fixture-retry-u"));
    run(&app, &["remove", "--offline", "fixture-retry-u"]);
    assert!(!run(&app, &["list"]).contains("fixture-retry-u"));

    run(root, &["new", "--python", "locked"]);
    let app = root.join("locked");
    for action in ["add", "sync"] {
        let mut command = cli(&app);
        command.args([action, "--locked", "--offline"]);
        if action == "add" {
            command.arg("fixture-retry-u");
        }
        let failed = command.output().unwrap();
        assert!(!failed.status.success(), "{failed:?}");
        assert!(
            String::from_utf8_lossy(&failed.stderr).contains("uv.lock"),
            "{failed:?}"
        );
        assert!(!app.join(".venv").exists());
        assert!(!app.join("uv.lock").exists());
    }
}

#[cfg(feature = "python")]
fn cache_fixture_index(root: &Path) -> url::Url {
    let filename = wheel(root, "fixture_cache_u", 42);
    let index = root.join("simple").join("fixture-cache-u");
    fs::create_dir_all(&index).unwrap();
    fs::copy(root.join("wheels").join(&filename), index.join(&filename)).unwrap();
    fs::write(
        index.join("index.html"),
        format!("<a href=\"{filename}\">{filename}</a>"),
    )
    .unwrap();
    url::Url::from_directory_path(root.join("simple")).unwrap()
}

#[test]
#[cfg(feature = "python")]
fn cargo_specs_reuse_one_offline_cache_across_projects() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let url = cache_fixture_index(root);
    let cache = root.join("shared-cache");
    let location = success(
        cli(root)
            .env("UV_CACHE_DIR", &cache)
            .args(["cache", "dir"])
            .output()
            .unwrap(),
    );
    assert_eq!(Path::new(location.trim()), cache);
    assert_eq!(
        success(
            cli(root)
                .env("UV_CACHE_DIR", &cache)
                .env("UV_DEFAULT_INDEX", url.as_str())
                .args([
                    "run",
                    "--offline",
                    "--with",
                    "fixture-cache-u@^1.0",
                    "-c",
                    "use fixture_cache_u; print(fixture_cache_u.value)"
                ])
                .output()
                .unwrap()
        ),
        "42\n"
    );
    assert!(!root.join(".venv").exists());
    for (name, spec) in [
        ("one", "fixture-cache-u@1.0.0"),
        ("two", "fixture-cache-u@^1.0"),
    ] {
        run(root, &["new", name]);
        let app = root.join(name);
        success(
            cli(&app)
                .env("UV_CACHE_DIR", &cache)
                .env("UV_LINK_MODE", "hardlink")
                .args(["add", "--offline", "--index", &format!("local={url}"), spec])
                .output()
                .unwrap(),
        );
        assert!(run(&app, &["list"]).contains("fixture-cache-u"));
        let metadata = fs::read_to_string(app.join("pyproject.toml")).unwrap();
        assert!(
            metadata.contains(if name == "one" {
                "fixture-cache-u==1.0.0"
            } else {
                "fixture-cache-u>=1.0,<2"
            }),
            "{metadata}"
        );
    }
    assert!(cache.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let inode = |app: &str| {
            root.join(app)
                .join(format!(
                    ".venv/lib/python{}/site-packages/fixture_cache_u/__init__.py",
                    u_python::linked_version()
                ))
                .metadata()
                .unwrap()
                .ino()
        };
        assert_eq!(inode("one"), inode("two"));
    }
}

#[test]
#[cfg(feature = "python")]
fn managed_sessions_refresh_on_group_and_extra_changes_and_respect_overrides() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let group = wheel(root, "fixture_group_u", 40);
    let extra = wheel(root, "fixture_extra_u", 2);
    run(root, &["new", "app"]);
    let app = root.join("app");
    run(
        &app,
        &[
            "add",
            "--offline",
            "--group",
            "tools",
            "--no-sync",
            &format!("../wheels/{group}"),
        ],
    );
    run(
        &app,
        &[
            "add",
            "--offline",
            "--optional",
            "plots",
            "--no-sync",
            &format!("../wheels/{extra}"),
        ],
    );
    let lock = fs::read(app.join("uv.lock")).unwrap();
    let export = run(&app, &["export", "--no-header"]);
    assert!(
        !export.contains(&group) && !export.contains(&extra),
        "{export}"
    );
    assert!(!run(&app, &["tree"]).contains("fixture-group-u"));
    assert_eq!(
        run(&app, &["run", "--offline", "-c", "print(7)"]).trim(),
        "7"
    );
    assert!(app.join(".venv/.ulang-ensured").exists());
    let config = app.join("u.toml");
    let original = fs::read_to_string(&config).unwrap();
    let modified = config.metadata().unwrap().modified().unwrap();
    fs::write(
        &config,
        format!("{original}\n[python]\ngroups = [\"tools\"]\nextras = [\"plots\"]\n"),
    )
    .unwrap();
    // An editor or checkout can preserve the timestamp across a selection change.
    fs::File::options()
        .write(true)
        .open(&config)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let export = run(&app, &["export", "--no-header"]);
    assert!(
        export.contains(&group) && export.contains(&extra),
        "{export}"
    );
    let selected = run(&app, &["export", "--no-header", "--only-group", "tools"]);
    assert!(
        selected.contains(&group) && !selected.contains(&extra),
        "{selected}"
    );
    assert!(run(&app, &["tree"]).contains("fixture-group-u"));
    assert!(!run(&app, &["tree", "--no-group=tools"]).contains("fixture-group-u"));
    assert_eq!(fs::read(app.join("uv.lock")).unwrap(), lock);
    let skip = || {
        let mut command = cli(&app);
        command.env("ULANG_UV", root.join("missing-uv"));
        command
    };
    success(
        skip()
            .env("ULANG_PYTHON_ENV", app.join(".venv"))
            .args(["run", "-c", "print(7)"])
            .output()
            .unwrap(),
    );
    success(
        skip()
            .args(["run", "--python-env", ".venv", "-c", "print(7)"])
            .output()
            .unwrap(),
    );
    success(
        skip()
            .args(["run", "--no-sync", "-c", "print(7)"])
            .output()
            .unwrap(),
    );
    let code = "use fixture_group_u; use fixture_extra_u; print(fixture_group_u.value + fixture_extra_u.value)";
    assert_eq!(run(&app, &["run", "--offline", "-c", code]).trim(), "42");
    success(skip().args(["run", "-c", code]).output().unwrap());
    // Removing a normal requirement must not remove configured tools or extras.
    let base = wheel(root, "fixture_base_u", 1);
    run(&app, &["add", "--offline", &format!("../wheels/{base}")]);
    assert_eq!(run(&app, &["run", "--no-sync", "-c", code]).trim(), "42");
    assert!(
        !cli(&app)
            .args(["remove", "--locked", "--offline", "fixture-base-u"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(run(&app, &["list"]).contains("fixture-base-u"));
    run(&app, &["remove", "--offline", "fixture-base-u"]);
    assert!(!run(&app, &["list"]).contains("fixture-base-u"));
    assert_eq!(run(&app, &["run", "--no-sync", "-c", code]).trim(), "42");
    run(
        &app,
        &["update", "--offline", "--group", "tools", "fixture-group-u"],
    );
    for command in ["sync", "update"] {
        run(&app, &["sync", "--offline", "--only-group", "tools"]);
        let selected = run(&app, &["list"]);
        assert!(
            selected.contains("fixture-group-u") && !selected.contains("fixture-extra-u"),
            "{selected}"
        );
        run(&app, &[command, "--offline"]);
        let restored = run(&app, &["list"]);
        assert!(
            restored.contains("fixture-group-u") && restored.contains("fixture-extra-u"),
            "{restored}"
        );
    }
    fs::write(
        &config,
        format!("{original}\n[python]\nauto-sync = false\n"),
    )
    .unwrap();
    success(skip().args(["run", "-c", code]).output().unwrap());
}

#[test]
#[cfg(feature = "python")]
fn isolated_run_preserves_stdin_and_script_arguments() {
    use std::{io::Write, process::Stdio};
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let base = wheel(dir, "fixture_base_u", 40);
    let extra = wheel(dir, "fixture_extra_u", 2);
    let mut child = cli(dir)
        .args([
            "run",
            "--offline",
            "--with",
            &format!("./wheels/{base}"),
            &format!("--with=./wheels/{extra}"),
            "-",
            "--",
            "--with",
            "value",
            "--offline",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"use sys\nuse fixture_base_u\nuse fixture_extra_u\nprint(fixture_base_u.value + fixture_extra_u.value)\nprint(sys.argv[1])\nprint(sys.argv[3])\n").unwrap();
    assert_eq!(
        success(child.wait_with_output().unwrap()),
        "42\n--with\n--offline\n"
    );
    assert!(!dir.join(".venv").exists());
    assert!(!dir.join("pyproject.toml").exists());
    assert!(!dir.join("uv.lock").exists());
}

#[test]
#[cfg(not(feature = "python"))]
fn project_management_works_without_embedding_python() {
    let tmp = tempfile::tempdir().unwrap();
    run(tmp.path(), &["new", "--python", "app"]);
    let app = tmp.path().join("app");
    assert!(app.join("pyproject.toml").is_file());
    if available() {
        assert!(run(&app, &["uv", "--version"]).starts_with("uv "));
    }
    assert_eq!(
        run(&app, &["run", "--offline", "-c", "print(42)"]).trim(),
        "42"
    );
    assert!(!app.join(".venv").exists());
}
