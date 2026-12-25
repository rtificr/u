//! Doctor must diagnose broken projects without repairing them or importing
//! any code from the project, its selected environment or its lockfiles.
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ulang"));
    cmd.current_dir(root)
        .env_remove("VIRTUAL_ENV")
        .env_remove("ULANG_EPHEMERAL")
        .env_remove("ULANG_PYTHON_ENV")
        .env_remove("ULANG_WORKSPACE_ROOT")
        .env_remove("UV_PROJECT_ENVIRONMENT")
        .env_remove("UV_PROJECT")
        .env("ULANG_UV", root.join("no-uv"))
        .env("ULANG_CACHE_DIR", root.join("u-cache"))
        .env("UV_CACHE_DIR", root.join("uv-cache"))
        .env("UV_OFFLINE", "1");
    cmd
}

fn report(cmd: &mut Command, ok: bool) -> Value {
    let result = cmd.arg("--json").output().unwrap();
    assert_eq!(result.status.success(), ok, "{result:?}");
    assert!(result.stderr.is_empty(), "{result:?}");
    let data: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(data["ok"], ok);
    data
}

fn check<'a>(data: &'a Value, name: &str) -> &'a Value {
    data["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name} check in {data}"))
}

#[test]
fn standalone_and_broken_locks_report_problems_without_creating_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let absent = report(cli(root).arg("doctor"), false);
    assert_eq!(check(&absent, "Project")["status"], "error");
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    assert!(
        cli(root)
            .args(["new", "app"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let good = report(
        cli(root).args(["doctor", "--manifest-path", "app/u.toml"]),
        true,
    );
    assert_eq!(check(&good, "u.lock")["status"], "ok");
    assert_eq!(check(&good, "uv")["status"], "info");
    assert_eq!(
        check(&good, "U cache")["message"],
        root.join("u-cache").to_str().unwrap()
    );

    let lock = root.join("app/u.lock");
    let bad = "invalid = 'https://alice:secret@host/path'";
    fs::write(&lock, bad).unwrap();
    let data = report(cli(&root.join("app/src")).arg("doctor"), false);
    assert_eq!(check(&data, "u.lock")["status"], "error");
    assert!(!data.to_string().contains("secret"));
    assert_eq!(fs::read_to_string(lock).unwrap(), bad);
    assert!(!root.join("app/.u").exists());
    assert!(!root.join("u-cache").exists());
}

#[test]
fn missing_python_tools_and_incompatible_environments_have_actionable_checks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("u.toml"), "[package]\nname='lab'\n").unwrap();
    fs::write(
        root.join("pyproject.toml"),
        "[project]\nname='study'\nversion='1.2.3'\n",
    )
    .unwrap();
    fs::create_dir(root.join(".venv")).unwrap();
    fs::write(root.join(".venv/pyvenv.cfg"), "version = 3.9.2\n").unwrap();
    let data = report(
        cli(root)
            .arg("doctor")
            .env("ULANG_CACHE_DIR", "https://user:secret@host/cache"),
        false,
    );
    for name in [".venv", "uv.lock", "uv"] {
        assert_eq!(check(&data, name)["status"], "error");
    }
    assert!(
        check(&data, "uv")["message"]
            .as_str()
            .unwrap()
            .contains("ULANG_UV")
    );
    assert!(
        check(&data, "uv.lock")["message"]
            .as_str()
            .unwrap()
            .contains("ulang sync")
    );
    assert!(!data.to_string().contains("secret"));
    assert!(!root.join("uv.lock").exists());
    assert!(!root.join("u.lock").exists());
    assert_eq!(fs::read_dir(root.join(".venv")).unwrap().count(), 1);
}

#[cfg(feature = "python")]
#[test]
fn doctor_reports_interpreter_choice_and_static_torch_status_without_importing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let uv = std::env::var_os("ULANG_UV").unwrap_or_else(|| "uv".into());
    let available = Command::new(&uv)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    fs::write(root.join("u.toml"), "[package]\nname='lab'\n").unwrap();
    fs::write(
        root.join("pyproject.toml"),
        "[project]\nname='lab'\nversion='0.1.0'\n[tool.ulang]\nmanaged=true\n",
    )
    .unwrap();
    fs::write(
        root.join("uv.lock"),
        "version=1\n[[package]]\nname='torch'\nversion='2.0.0'\n",
    )
    .unwrap();
    let venv = root.join(".venv");
    let version = u_python::linked_version();
    let site = if cfg!(windows) {
        venv.join("Lib/site-packages")
    } else {
        venv.join(format!("lib/python{version}/site-packages"))
    };
    let interpreter = u_project::environment_interpreter(&venv);
    fs::create_dir_all(&site).unwrap();
    fs::create_dir_all(interpreter.parent().unwrap()).unwrap();
    fs::write(&interpreter, "Not a runnable interpreter\n").unwrap();
    fs::write(
        venv.join("pyvenv.cfg"),
        format!("implementation=CPython\nversion_info = {version}.1\n"),
    )
    .unwrap();
    let mut cmd = cli(&root);
    cmd.arg("doctor").env("VIRTUAL_ENV", root.join("unrelated"));
    if available {
        cmd.env("ULANG_UV", &uv);
    }
    let missing = report(&mut cmd, available);
    assert_eq!(check(&missing, "VIRTUAL_ENV")["status"], "info");
    assert_eq!(
        check(&missing, "Interpreter")["message"],
        interpreter.to_str().unwrap()
    );
    assert_eq!(check(&missing, "torch")["status"], "warn");
    if available {
        assert_eq!(
            check(&missing, "Python cache")["message"],
            root.join("uv-cache").to_str().unwrap()
        );
    }
    fs::create_dir(site.join("torch")).unwrap();
    fs::write(
        site.join("torch/__init__.py"),
        "raise RuntimeError('doctor must not import me')\n",
    )
    .unwrap();
    let data = report(cli(&root).arg("doctor"), false);
    assert_eq!(check(&data, "torch")["status"], "info");
    let selection = report(
        cli(&root)
            .arg("doctor")
            .env("ULANG_PYTHON_ENV", root.join("bad-override")),
        false,
    );
    assert_eq!(check(&selection, "Selection")["status"], "warn");
    assert_eq!(check(&selection, "Interpreter")["status"], "error");
    for name in [
        "u-cache",
        "uv-cache",
        ".u",
        ".venv/.ulang-updated",
        ".venv/.ulang-ensured",
    ] {
        assert!(!root.join(name).exists(), "unexpected write to {name}");
    }
}

#[test]
fn explicitly_requested_python_config_cannot_be_missing_or_malformed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("u.toml"),
        "[package]\nname='lab'\n[python]\nauto-sync=true\n",
    )
    .unwrap();
    let data = report(cli(root).arg("doctor"), false);
    assert_eq!(check(&data, "pyproject.toml")["status"], "error");
    fs::write(
        root.join("pyproject.toml"),
        "[project]\nname='lab'\nversion='1.0'\n",
    )
    .unwrap();
    fs::write(root.join("uv.lock"), "bad='secret\n").unwrap();
    let data = report(cli(root).arg("doctor"), false);
    assert_eq!(check(&data, "uv.lock")["status"], "error");
    assert!(!data.to_string().contains("secret"));
    assert!(!root.join(".venv").exists());
}
