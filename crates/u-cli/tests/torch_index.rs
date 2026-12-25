//! Exercise real uv project edits without downloading any wheels.
#![cfg(feature = "python")]

use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;
use toml::Value;

const CPU: &str = "https://download.pytorch.org/whl/cpu";
const PRIVATE: &str = r#"# hand-maintained project
[project]
name = "workbench"
version = "1.0.0"
requires-python = ">=3.13,<3.15"
dependencies = []

[[tool.uv.index]]
name = "company"
url = "https://packages.example.invalid/simple"
explicit = true

[tool.uv.sources]
acme = { index = "company" } # keep this source
"#;

fn invoke(root: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ulang"));
    for (key, _) in env::vars_os() {
        if key.to_string_lossy().starts_with("UV_") {
            cmd.env_remove(key);
        }
    }
    cmd.current_dir(root)
        .args(args)
        .env("UV_CACHE_DIR", root.join(".test-cache"))
        .env("UV_OFFLINE", "1")
        .env("UV_PYTHON_DOWNLOADS", "never")
        .env("XDG_CONFIG_HOME", root.join(".test-config"))
        .env_remove("ULANG_WORKSPACE_ROOT")
        .env_remove("ULANG_EPHEMERAL")
        .env_remove("ULANG_PYTHON_ENV")
        .env_remove("VIRTUAL_ENV")
        .env_remove("PYTHONPATH")
        .output()
        .unwrap()
}

fn run(root: &Path, args: &[&str]) {
    let output = invoke(root, args);
    assert!(output.status.success(), "ulang {args:?}: {output:?}");
}

fn project() -> Option<TempDir> {
    let uv = env::var_os("ULANG_UV").unwrap_or_else(|| "uv".into());
    match Command::new(uv).arg("--version").output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Skipping torch index test because uv is unavailable");
            return None;
        }
        result => assert!(result.unwrap().status.success()),
    }
    let root = tempfile::tempdir().unwrap();
    run(root.path(), &["init", "--name", "workbench"]);
    Some(root)
}

fn metadata(root: &Path) -> Value {
    toml::from_str(&fs::read_to_string(root.join("pyproject.toml")).unwrap()).unwrap()
}

fn assert_cpu_index(doc: &Value, expected: &[&str]) {
    let uv = &doc["tool"]["uv"];
    let mut matches = uv["index"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|index| index["name"].as_str() == Some("pytorch-cpu"));
    let cpu = matches.next().unwrap();
    assert!(matches.next().is_none(), "duplicate CPU index");
    assert_eq!(cpu["url"].as_str(), Some(CPU));
    assert_eq!(cpu["explicit"].as_bool(), Some(true));
    assert_ne!(cpu.get("default").and_then(Value::as_bool), Some(true));
    let sources = uv["sources"].as_table().unwrap();
    for name in expected {
        assert_eq!(sources[*name]["index"].as_str(), Some("pytorch-cpu"));
    }
    for (name, source) in sources {
        if !expected.contains(&name.as_str()) {
            assert_ne!(
                source.get("index").and_then(Value::as_str),
                Some("pytorch-cpu")
            );
        }
    }
}

#[test]
fn cpu_index_only_pins_requested_torch_packages_and_their_torch_dependency() {
    for (package, expected) in [
        ("torch", &["torch"][..]),
        ("torchvision", &["torch", "torchvision"][..]),
        ("torchaudio", &["torch", "torchaudio"][..]),
    ] {
        let Some(tmp) = project() else { return };
        let root = tmp.path();
        let args = [
            "add",
            package,
            "numpy",
            "--torch-cpu",
            "--offline",
            "--frozen",
        ];
        run(root, &args);
        let doc = metadata(root);
        assert_cpu_index(&doc, expected);
        assert_eq!(
            doc["tool"]["uv"]["sources"].as_table().unwrap().len(),
            expected.len()
        );
        let deps = doc["project"]["dependencies"].as_array().unwrap();
        assert_eq!(deps.len(), expected.len() + 1);
        for direct in expected.iter().copied().chain(["numpy"]) {
            assert!(deps.iter().any(|v| v.as_str() == Some(direct)));
        }
        run(root, &args);
        assert_eq!(metadata(root), doc);
        assert!(!root.join("uv.lock").exists());
        assert!(!root.join(".venv").exists());
    }
}

#[test]
fn mixed_cpu_add_preserves_private_sources_and_comments() {
    let Some(tmp) = project() else { return };
    let root = tmp.path();
    let path = root.join("pyproject.toml");
    fs::write(
        &path,
        PRIVATE.replace("dependencies = []", "dependencies = ['acme']"),
    )
    .unwrap();
    let original = metadata(root);
    run(
        root,
        &[
            "add",
            "torch",
            "torchvision",
            "torchaudio",
            "requests",
            "--torch-cpu",
            "--offline",
            "--frozen",
        ],
    );
    let doc = metadata(root);
    assert_cpu_index(&doc, &["torch", "torchvision", "torchaudio"]);
    let dependencies = doc["project"]["dependencies"].as_array().unwrap();
    for name in ["acme", "requests", "torch", "torchvision", "torchaudio"] {
        assert!(dependencies.iter().any(|v| v.as_str() == Some(name)));
    }
    let uv = &doc["tool"]["uv"];
    let old = &original["tool"]["uv"];
    assert!(uv["index"].as_array().unwrap().contains(&old["index"][0]));
    assert_eq!(uv["sources"]["acme"], old["sources"]["acme"]);
    assert!(uv["sources"].get("requests").is_none());
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains("# hand-maintained project"));
    assert!(text.contains("# keep this source"));
}

#[test]
fn ordinary_named_index_keeps_uv_semantics() {
    let Some(tmp) = project() else { return };
    let root = tmp.path();
    run(
        root,
        &[
            "add",
            "torch",
            "--offline",
            "--frozen",
            "--index",
            "custom=https://packages.example.invalid/simple",
        ],
    );
    let doc = metadata(root);
    let uv = &doc["tool"]["uv"];
    assert_eq!(uv["index"].as_array().unwrap().len(), 1);
    assert_eq!(uv["sources"]["torch"]["index"].as_str(), Some("custom"));
    assert_ne!(
        uv["index"][0].get("explicit").and_then(Value::as_bool),
        Some(true)
    );
}

#[test]
fn conflicting_cpu_index_or_source_does_not_change_project_or_environment() {
    for (config, package) in [
        (PRIVATE.replace("company", "pytorch-cpu"), "torch"),
        (PRIVATE.replace("acme =", "torch ="), "torch"),
        (PRIVATE.replace("acme =", "torch ="), "torchvision"),
    ] {
        let Some(tmp) = project() else { return };
        let root = tmp.path();
        fs::write(root.join("pyproject.toml"), config).unwrap();
        run(root, &["sync", "--python-only", "--offline"]);
        fs::write(root.join(".venv/keep"), "unrelated data").unwrap();
        let snapshot = || {
            [
                "u.toml",
                "u.lock",
                "pyproject.toml",
                "uv.lock",
                ".venv/pyvenv.cfg",
                ".venv/keep",
            ]
            .map(|file| fs::read(root.join(file)).unwrap())
        };
        let before = snapshot();
        let output = invoke(
            root,
            &["add", package, "--torch-cpu", "--offline", "--frozen"],
        );
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("torch"),
            "{output:?}"
        );
        assert_eq!(snapshot(), before);
    }
}

#[test]
fn failed_cpu_resolution_rolls_back_new_and_existing_python_metadata() {
    for original in [None, Some(PRIVATE)] {
        let Some(tmp) = project() else { return };
        let root = tmp.path();
        let path = root.join("pyproject.toml");
        if let Some(text) = original {
            fs::write(&path, text).unwrap();
        }
        let native_lock = fs::read(root.join("u.lock")).unwrap();
        // The private uv cache is cold. Resolve offline to force a real uv
        // failure after index setup, without creating a virtual environment.
        let output = invoke(
            root,
            &["add", "torch", "--torch-cpu", "--offline", "--no-sync"],
        );
        assert!(!output.status.success(), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("torch") && error.contains("cache"),
            "{error}"
        );
        match original {
            Some(text) => assert_eq!(fs::read_to_string(&path).unwrap(), text),
            None => assert!(!path.exists()),
        }
        assert_eq!(fs::read(root.join("u.lock")).unwrap(), native_lock);
        assert!(!root.join("uv.lock").exists());
        assert!(!root.join(".venv").exists());
    }
}
