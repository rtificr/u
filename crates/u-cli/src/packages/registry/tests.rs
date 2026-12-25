use super::*;
use tempfile::{TempDir, tempdir};

fn project(name: &str, version: Option<&str>) -> TempDir {
    let dir = tempdir().unwrap();
    let version = version.map_or(String::new(), |v| format!("version = {v:?}\n"));
    fs::write(
        dir.path().join("u.toml"),
        format!("[package]\nname = {name:?}\n{version}"),
    )
    .unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.u"), "pub let label = \"京都\"\n").unwrap();
    dir
}

fn package() -> Archive {
    pack(project("demo", Some("1.0.0")).path()).unwrap()
}

#[test]
fn builds_are_reproducible_and_capture_only_the_allowed_source() {
    let first = project("demo", Some("1.0.0"));
    let second = project("demo", Some("1.0.0"));
    let files = [
        ("README.md", "hello\n"),
        ("LICENSE-MIT", "permission\n"),
        ("src/adapters/model.ui", "module model\n"),
        (
            "src/adapters/model.py",
            "raise RuntimeError('do not import')\n",
        ),
        ("src/adapters/model.pyi", "class Model: ...\n"),
        ("src/adapters/py.typed", ""),
    ];
    for (dir, reverse) in [(&first, false), (&second, true)] {
        fs::create_dir(dir.path().join("src/adapters")).unwrap();
        let mut order = files;
        if reverse {
            order.reverse();
        }
        for (path, text) in order {
            fs::write(dir.path().join(path), text).unwrap();
        }
    }
    for path in [
        ".env",
        "tests/token.u",
        ".git/config",
        "src/weights.pt",
        "src/.env",
        "src/.secret.py",
        "src/__pycache__/config.py",
        "src/node_modules/other.u",
        "src/env/pyvenv.cfg",
        "src/env/site.py",
        "src/download/CACHEDIR.TAG",
        "src/download/private.u",
        "src/nested/u.toml",
        "src/nested/auth.py",
    ] {
        let file = first.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "private-data").unwrap();
    }
    let archive = pack(first.path()).unwrap();
    assert_eq!(archive.bytes, pack(second.path()).unwrap().bytes);
    assert!(
        !std::str::from_utf8(&archive.bytes)
            .unwrap()
            .contains("private-data")
    );
    let out = tempdir().unwrap();
    let package = out.path().join("dist/demo.upkg");
    archive.write(&package).unwrap();
    let loaded = load(&package).unwrap();
    assert_eq!(loaded.sha256, archive.sha256);
    assert_eq!(
        loaded.manifest().unwrap(),
        fs::read_to_string(first.path().join("u.toml")).unwrap()
    );
    let dest = out.path().join("consumer/pkg");
    loaded.extract(&dest).unwrap();
    for (path, text) in files {
        assert_eq!(fs::read_to_string(dest.join(path)).unwrap(), text);
    }
    assert_eq!(pack(&dest).unwrap().bytes, archive.bytes);
}

#[test]
fn git_snapshots_can_omit_a_version_but_releases_cannot() {
    let project = project("demo", None);
    assert!(pack(project.path()).is_err());
    let archive = snapshot(project.path()).unwrap();
    assert_eq!(archive.version, Version::new(0, 0, 0));
    let target = project.path().join("registry");
    assert!(publish(&target, &archive).is_err());
    assert!(!target.exists());
    let path = project.path().join("snapshot.upkg");
    archive.write(&path).unwrap();
    load(&path)
        .unwrap()
        .extract(&project.path().join("snapshot"))
        .unwrap();
}

#[test]
fn installed_sources_reject_extra_files_except_generated_bytecode() {
    for name in [
        "extra.txt",
        "src/tool.so",
        "src/.hidden.py",
        "src/venv/injected.u",
        "src/__pycache__/init.py",
        "src/pyvenv.cfg",
    ] {
        let dir = project("demo", Some("1.0.0"));
        let file = dir.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "extra").unwrap();
        assert!(snapshot(dir.path()).is_err(), "{name}");
    }
    let dir = project("demo", Some("1.0.0"));
    let expected = pack(dir.path()).unwrap();
    fs::create_dir(dir.path().join("src/__pycache__")).unwrap();
    fs::write(
        dir.path().join("src/__pycache__/model.cpython-313.pyc"),
        b"cache",
    )
    .unwrap();
    assert_eq!(snapshot(dir.path()).unwrap().bytes, expected.bytes);
}

#[test]
fn publishing_is_immutable_and_queries_are_semver_ordered() {
    let root = tempdir().unwrap();
    let registry = root.path().join("registry");
    assert!(search(&registry, "").unwrap().is_empty());
    assert!(!registry.exists());
    for (name, version) in [
        ("grid", "1.10.0"),
        ("agent", "2.1.0"),
        ("grid", "1.2.0"),
        ("grid", "1.2.0-rc.4"),
    ] {
        let archive = pack(project(name, Some(version)).path()).unwrap();
        let path = publish(&registry, &archive).unwrap();
        assert_eq!(path, registry.join(name).join(format!("{version}.upkg")));
        let changed = project(name, Some(version));
        fs::write(changed.path().join("src/lib.u"), "print(42)").unwrap();
        assert!(publish(&registry, &pack(changed.path()).unwrap()).is_err());
        assert_eq!(load(&path).unwrap().bytes, archive.bytes);
        assert!(archive.write(&path).is_err());
    }
    let expected = ["1.2.0-rc.4", "1.2.0", "1.10.0"].map(|v| Version::parse(v).unwrap());
    assert_eq!(versions(&registry, "grid").unwrap(), expected);
    assert!(versions(&registry, "../grid").is_err());
    assert_eq!(
        search(&registry, "RI").unwrap(),
        expected.map(|v| ("grid".into(), v))
    );
    assert_eq!(search(&registry, "").unwrap()[0].0, "agent");
    assert!(versions(&registry, "absent").unwrap().is_empty());
}

#[test]
fn concurrent_publications_have_exactly_one_winner() {
    let root = tempdir().unwrap();
    let archive = package();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| publish(root.path(), &archive));
        let second = scope.spawn(|| publish(root.path(), &archive));
        let results = [first.join().unwrap(), second.join().unwrap()];
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    });
    assert_eq!(fs::read_dir(root.path().join("demo")).unwrap().count(), 1);
    assert_eq!(
        load(&file(root.path(), "demo", &archive.version))
            .unwrap()
            .bytes,
        archive.bytes
    );
}

#[test]
fn extraction_never_merges_with_an_existing_directory_or_file() {
    let dir = tempdir().unwrap();
    let dest = dir.path().join("package");
    fs::create_dir(&dest).unwrap();
    let archive = package();
    assert!(archive.extract(&dest).is_err());
    let original = dest.join("u.toml");
    fs::write(&original, "keep this").unwrap();
    assert!(archive.extract(&dest).is_err());
    assert!(archive.extract(&original).is_err());
    assert_eq!(fs::read_to_string(original).unwrap(), "keep this");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn hostile_names_and_file_directory_collisions_are_rejected_even_with_a_valid_digest() {
    let dir = tempdir().unwrap();
    let original = package();
    let mut bundle = decode(&original.bytes).unwrap();
    bundle.files.insert("src/one/two.u".into(), String::new());
    let path = dir.path().join("bad.upkg");
    let dest = dir.path().join("extract");
    for name in [
        "/absolute.u",
        "src/../../escaped.u",
        "src//empty.py",
        "src/./dot.ui",
        "src/C:/bad.u",
        "src/nul.txt.u",
        "src/PRN.py",
        "src/com1/foo.u",
        "src/a:b.ui",
        "src/dir./bad.u",
        "src/..\\escaped.u",
        "src/a\nbad.u",
        "src/β.u",
        "src/.git/config.py",
        "src/.hidden.u",
        "src/one",
        "src/One/x.ui",
        "src/Lib.u",
        "src/lib.u/child.u",
        "src/secret.json",
        "src/node_modules/tool.py",
        "extra.u",
        ".env",
        "u.lock",
    ] {
        bundle.files.insert(name.into(), "data".into());
        bundle.files_sha256 = files_digest(&bundle.files).unwrap();
        let bytes = serde_json::to_vec(&bundle).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(load(&path).is_err(), "{name}");
        let bad = Archive::new(original.name.clone(), original.version.clone(), bytes);
        assert!(bad.extract(&dest).is_err(), "{name}");
        assert!(!dest.exists());
        bundle.files.remove(name);
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn content_and_encoding_changes_are_detected() {
    let archive = package();
    let mut bundle = decode(&archive.bytes).unwrap();
    let text = std::str::from_utf8(&archive.bytes).unwrap();
    let duplicate = text.replacen("\"files\":{", "\"files\":{\"u.toml\":\"\" ,", 1);
    assert!(decode(duplicate.as_bytes()).is_err());
    assert!(decode(format!("{text}\n").as_bytes()).is_err());
    assert!(decode(&archive.bytes[..archive.bytes.len() - 1]).is_err());
    bundle.format = 2;
    assert!(decode(&serde_json::to_vec(&bundle).unwrap()).is_err());
    bundle.format = FORMAT;
    bundle.files.insert("src/lib.u".into(), "print(999)".into());
    assert!(decode(&serde_json::to_vec(&bundle).unwrap()).is_err());
}

#[test]
fn invalid_metadata_binary_files_and_oversized_packages_are_rejected() {
    for (name, version) in [("Invalid", "0.1.0"), ("nul", "0.1.0"), ("demo", "0.1")] {
        assert!(pack(project(name, Some(version)).path()).is_err());
    }
    let dir = project("demo", Some("1.0.0"));
    let source = dir.path().join("src/lib.u");
    for bytes in [b"\xff", b"\0"] {
        fs::write(&source, bytes).unwrap();
        assert!(pack(dir.path()).is_err());
    }
    let too_large = fs::File::create(&source).unwrap();
    too_large.set_len(MAX_ARCHIVE as u64 + 1).unwrap();
    assert!(pack(dir.path()).is_err());
    assert!(load(&source).is_err());
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_export_private_data_or_redirect_publishing() {
    use std::os::unix::fs::symlink;
    let root = tempdir().unwrap();
    let dir = project("demo", Some("1.0.0"));
    let private = root.path().join("secret");
    fs::write(&private, "sensitive").unwrap();
    symlink(&private, dir.path().join("src/data.u")).unwrap();
    assert!(pack(dir.path()).is_err());
    let linked = project("demo", Some("1.0.0"));
    fs::hard_link(&private, linked.path().join("src/data.py")).unwrap();
    assert!(pack(linked.path()).is_err());
    let archive = package();
    let registry = tempdir().unwrap();
    let alias = registry.path().join("demo");
    symlink(root.path(), &alias).unwrap();
    assert!(publish(registry.path(), &archive).is_err());
    assert!(publish(&alias, &archive).is_err());
    assert!(versions(registry.path(), "demo").is_err());
    assert!(archive.extract(&alias).is_err());
    assert!(archive.write(&alias.join("bad.upkg")).is_err());
    let trap = registry.path().join("trap.upkg");
    symlink(&private, &trap).unwrap();
    assert!(load(&trap).is_err());
    assert!(archive.write(&trap).is_err());
    assert_eq!(fs::read_to_string(private).unwrap(), "sensitive");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}
