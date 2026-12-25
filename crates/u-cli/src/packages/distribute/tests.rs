use super::*;
use std::fs;
use tempfile::{TempDir, tempdir};

fn package(extra: &str) -> TempDir {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("u.toml"),
        format!("[package]\nname = \"tensor\"\nversion = \"1.2.0\"\n{extra}"),
    )
    .unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.u"), "pub let n = 3\n").unwrap();
    dir
}

#[test]
fn registry_selection_is_explicit_then_environment_then_user_data() {
    let root = tempdir().unwrap();
    let xdg = root.path().join("data");
    let home = root.path().join("home");
    let vars = |key: &str| match key {
        "ULANG_REGISTRY" => Some(OsString::from("my-registry")),
        "XDG_DATA_HOME" => Some(xdg.clone().into_os_string()),
        "HOME" => Some(home.clone().into_os_string()),
        _ => None,
    };
    assert_eq!(
        location(Some("explicit".into()), vars).unwrap(),
        Path::new("explicit")
    );
    assert_eq!(location(None, vars).unwrap(), Path::new("my-registry"));
    assert_eq!(
        location(None, |k| if k == "ULANG_REGISTRY" { None } else { vars(k) }).unwrap(),
        xdg.join("ulang/registry")
    );
    assert_eq!(
        location(None, |k| if k == "HOME" { vars(k) } else { None }).unwrap(),
        home.join(".local/share/ulang/registry")
    );
    assert!(location(None, |_| None).is_err());
    assert!(location(Some(PathBuf::new()), vars).is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn release_checks_only_shipped_files_and_omits_dev_dependencies() {
    let dir = package("[dev-dependencies]\nlocal = { path = \"../private-tests\" }\n");
    let root = dir.path().canonicalize().unwrap();
    let manifest = fs::read_to_string(root.join("u.toml")).unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(root.join("tests/wip.u"), "invalid = (").unwrap();
    fs::create_dir(root.join("src/other")).unwrap();
    fs::write(root.join("src/other/u.toml"), "").unwrap();
    fs::write(root.join("src/other/broken.u"), "let = ").unwrap();
    fs::write(root.join("src/lib.u"), "pub let n = 3\nassert(false)\n").unwrap();
    fs::write(root.join("src/helper.py"), "raise RuntimeError()\n").unwrap();
    let archive = checked_package(&root, false).unwrap();
    assert!(!archive.manifest().unwrap().contains("private-tests"));
    assert!(!archive.manifest().unwrap().contains("dev-dependencies"));
    assert_eq!(fs::read_to_string(root.join("u.toml")).unwrap(), manifest);
    let install = root.join("install");
    archive.extract(&install).unwrap();
    assert_eq!(registry::snapshot(&install).unwrap().bytes, archive.bytes);
    assert!(!install.join("src/other").exists());
    assert!(!install.join("tests").exists());
    assert!(install.join("src/helper.py").is_file());
    assert!(!root.join("u.lock").exists());
    fs::write(root.join("src/lib.u"), "pub let = (").unwrap();
    assert!(checked_package(&root, false).is_err());
}

#[test]
fn nonportable_or_unlocked_dependencies_cannot_be_released() {
    for dep in [
        r#"{ path = "../local" }"#,
        r#"{ path = "../local", version = "1" }"#,
        r#"{ git = "." }"#,
        r#"{ git = "file:///" }"#,
        r#"{ git = "https://secret@example.invalid/repo" }"#,
    ] {
        let dir = package(&format!("[dependencies]\nlib = {dep}\n"));
        // Relative Git sources are now rejected at manifest validation,
        // before the release portability checks are reached.
        let status =
            files::manifest(dir.path()).and_then(|(_, manifest)| check_dependencies(&manifest));
        assert!(status.is_err(), "{dep}");
    }
    let dir = package("[dependencies]\nlib = \"1\"\n");
    assert!(checked_package(dir.path(), false).is_err());
    assert!(!dir.path().join("u.lock").exists());
    let dir = package("");
    assert!(checked_package(dir.path(), true).is_err());
    assert!(!dir.path().join("u.lock").exists());
}

#[test]
fn builds_reuse_only_identical_archives_and_publish_is_immutable() {
    let dir = package("");
    let root = dir.path();
    let path = root.join("dist/tensor-1.2.0.upkg");
    let store = root.join("registry with spaces");
    let registry_args = vec![OsString::from("--registry"), store.clone().into_os_string()];
    let mut dry = registry_args.clone();
    dry.push("--dry-run".into());
    let run = |action, args| {
        assert_eq!(project(root, action, args).unwrap(), ExitCode::SUCCESS);
    };
    run("publish", dry.clone());
    assert!(!store.exists());
    run("build", vec!["--dry-run".into()]);
    assert!(!root.join("dist").exists());
    run("build", vec!["--offline".into()]);
    let original = fs::read(&path).unwrap();
    run("build", vec!["--json".into()]);
    run("publish", registry_args.clone());
    assert_eq!(fs::read(store.join("tensor/1.2.0.upkg")).unwrap(), original);
    assert!(project(root, "publish", dry).is_err());
    assert!(project(root, "publish", registry_args.clone()).is_err());
    let mut query = registry_args.clone();
    query.extend([OsString::from("TENS"), OsString::from("--json")]);
    assert_eq!(search(query).unwrap(), ExitCode::SUCCESS);
    fs::write(root.join("src/lib.u"), "pub let n = 4\n").unwrap();
    assert!(project(root, "build", vec![]).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(project(root, "build", registry_args).is_err());
    assert!(project(root, "publish", vec!["--out-dir=bad".into()]).is_err());
    assert!(project(root, "build", vec!["--unknown-flag".into()]).is_err());
    let alternate = root.join("artifacts");
    run(
        "build",
        vec!["--out-dir".into(), alternate.clone().into_os_string()],
    );
    assert_ne!(
        fs::read(alternate.join("tensor-1.2.0.upkg")).unwrap(),
        original
    );
}
