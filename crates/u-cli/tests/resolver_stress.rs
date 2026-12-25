//! Resolve real published U packages in a fresh local registry. No developer
//! cache, user Python environment or network access is needed.
mod common;

use common::{Output, cli, cli_with_env};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs};
use tempfile::TempDir;
use u_project::package::Lock;

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        f.package("app", "app", "1.0.0", "");
        f
    }

    fn command(&self, dir: &str, args: &[&str]) -> Output {
        let root = self.0.path();
        cli_with_env(
            &root.join(dir),
            args,
            &[],
            &[
                ("ULANG_CACHE_DIR", &root.join("cache")),
                ("ULANG_REGISTRY", &root.join("registry")),
                ("ULANG_UV", &root.join("unused-uv")),
            ],
        )
    }

    fn run(&self, dir: &str, args: &[&str]) -> String {
        let result = self.command(dir, args);
        assert!(result.ok, "in {dir}, ulang {args:?}: {}", result.err);
        result.out
    }

    fn package(&self, dir: &str, name: &str, version: &str, deps: &str) {
        let path = self.0.path().join(dir);
        fs::create_dir_all(path.join("src")).unwrap();
        fs::write(
            path.join("u.toml"),
            format!("[package]\nname = '{name}'\nversion = '{version}'\n[dependencies]\n{deps}\n"),
        )
        .unwrap();
        fs::write(path.join("src/lib.u"), "pub let value: int = 42\n").unwrap();
    }

    fn release(&self, name: &str, version: &str, deps: &str) {
        let dir = format!("{name}-{version}");
        self.package(&dir, name, version, deps);
        if !deps.is_empty() {
            self.run(&dir, &["sync", "--native", "--offline"]);
        }
        self.run(&dir, &["publish", "--offline"]);
    }

    fn lock(&self) -> Lock {
        let path = self.0.path().join("app/u.lock");
        Lock::parse(&path, &fs::read_to_string(&path).unwrap()).unwrap()
    }

    // Construct many tiny v1 bundles without starting hundreds of subprocesses.
    // The fanout test first checks this template against a real CLI publication.
    fn bundle(name: &str, version: &str) -> Vec<u8> {
        let manifest =
            format!("[package]\nname = '{name}'\nversion = '{version}'\n[dependencies]\n\n");
        let entries = BTreeMap::from([
            ("src/lib.u", "pub let value: int = 42\n"),
            ("u.toml", manifest.as_str()),
        ]);
        let files = serde_json::to_string(&entries).unwrap();
        let hash = Sha256::digest(files.as_bytes());
        format!(r#"{{"format":1,"files_sha256":"{hash:x}","files":{files}}}"#).into_bytes()
    }
}

#[test]
fn unrelated_sibling_choices_do_not_block_a_local_backtrack() {
    let f = Fixture::new();
    for major in [1, 2] {
        let version = format!("{major}.0.0");
        f.release("abi", &version, "");
        f.release("adapter", &version, &format!("abi = '{major}'"));
    }
    // adapter v2 cannot use abi v1. None of the other choices can repair it.
    // Enumerating their Cartesian product would exceed the resolution budget.
    let mut deps = String::from("abi = '1'\nadapter = '*'\n");
    for i in 0..16 {
        let name = format!("feature-{i}");
        for version in ["1.0.0", "2.0.0"] {
            f.release(&name, version, "");
        }
        deps.push_str(&format!("{name} = '*'\n"));
    }
    f.package("app", "app", "1.0.0", &deps);
    f.run("app", &["sync", "--native", "--offline"]);
    let lock = f.lock();
    assert_eq!(lock.package.len(), 19);
    for package in lock.package.iter().skip(1) {
        let expected = if package.name.starts_with("feature-") {
            "2.0.0"
        } else {
            "1.0.0"
        };
        assert_eq!(
            package.version.as_deref(),
            Some(expected),
            "{}",
            package.name
        );
    }
    f.run("app", &["sync", "--native", "--check", "--locked"]);
}

#[test]
fn a_conflict_in_the_last_sibling_can_cross_a_wide_set_of_independent_choices() {
    let f = Fixture::new();
    for major in [1, 2] {
        let version = format!("{major}.0.0");
        f.release("abi", &version, "");
        f.release("adapter", &version, &format!("abi = '{major}'"));
    }
    f.release("z-constraint", "1.0.0", "abi = '1'");
    let registry = f.0.path().join("registry");
    assert_eq!(
        Fixture::bundle("abi", "1.0.0"),
        fs::read(registry.join("abi/1.0.0.upkg")).unwrap()
    );
    // Keep the dependency depth at three while creating more than 128
    // simultaneous decisions. The final sibling forces the first one to change.
    let mut deps = String::from("adapter = '*'\nz-constraint = '*'\n");
    for i in 0..132 {
        let name = format!("independent-{i}");
        let dir = registry.join(&name);
        fs::create_dir(&dir).unwrap();
        for version in ["1.0.0", "2.0.0"] {
            fs::write(
                dir.join(format!("{version}.upkg")),
                Fixture::bundle(&name, version),
            )
            .unwrap();
        }
        deps.push_str(&format!("{name} = '*'\n"));
    }
    f.package("app", "app", "1.0.0", &deps);
    f.run("app", &["lock", "--native", "--offline"]);
    let lock = f.lock();
    assert_eq!(lock.package.len(), 136);
    assert_eq!(
        lock.managed("adapter").unwrap().version.as_deref(),
        Some("1.0.0")
    );
    assert_eq!(
        lock.managed("abi").unwrap().version.as_deref(),
        Some("1.0.0")
    );
    assert!(
        lock.package
            .iter()
            .filter(|p| p.name.starts_with("independent-"))
            .all(|p| p.version.as_deref() == Some("2.0.0"))
    );
    f.run("app", &["lock", "--native", "--check"]);
}

#[test]
fn exhausting_a_choice_remembers_earlier_conflicting_ancestors() {
    let f = Fixture::new();
    for major in [1, 2] {
        let version = format!("{major}.0.0");
        f.release("shared", &version, "");
        f.release("runtime", &version, "");
        f.release("adapter", &version, &format!("shared = '{major}'"));
    }
    // With adapter v2, plugin v2 fails on shared and v1 fails on runtime.
    // Only the *first* conflict points back to adapter. The solver needs both.
    f.release("plugin", "2.0.0", "shared = '1'");
    f.release("plugin", "1.0.0", "runtime = '2'");
    f.package(
        "app",
        "app",
        "1.0.0",
        "adapter = '*'\nplugin = '*'\nruntime = '1'",
    );
    f.run("app", &["sync", "--native", "--offline"]);
    let lock = f.lock();
    assert_eq!(lock.package.len(), 5);
    for (name, version) in [
        ("adapter", "1.0.0"),
        ("plugin", "2.0.0"),
        ("runtime", "1.0.0"),
        ("shared", "1.0.0"),
    ] {
        assert_eq!(
            lock.managed(name).unwrap().version.as_deref(),
            Some(version),
            "{name}"
        );
    }
}

#[test]
fn alias_updates_converge_on_one_pin_and_preserve_a_compatible_unrelated_pin() {
    let f = Fixture::new();
    for name in ["matrix", "other"] {
        f.release(name, "1.0.0", "");
    }
    f.package(
        "app", "app", "1.0.0",
        "a = { package = 'matrix', version = '^1' }\nb = { package = 'matrix', version = '<1.2' }\nother = '1'",
    );
    f.run("app", &["sync", "--native", "--offline"]);
    for name in ["matrix", "other"] {
        f.release(name, "1.1.0", "");
        f.release(name, "1.2.0", "");
    }
    f.run("app", &["update", "--native", "b", "--offline"]);
    let lock = f.lock();
    assert_eq!(lock.package.len(), 3);
    assert_eq!(
        lock.managed("matrix").unwrap().version.as_deref(),
        Some("1.1.0")
    );
    assert_eq!(
        lock.managed("other").unwrap().version.as_deref(),
        Some("1.0.0")
    );
    let source = f.0.path().join("app/src/main.u");
    fs::write(&source, "use a\nuse b\nprint(a.value + b.value)\n").unwrap();
    let checked = cli(&f.0.path().join("app"), &["check"]);
    assert!(checked.ok, "{}", checked.err);
    assert_eq!(f.run("app", &["run", "--frozen"]), "84\n");
}

#[test]
fn malformed_or_inconsistent_lock_entries_never_install_or_rewrite_metadata() {
    let f = Fixture::new();
    f.release("matrix", "1.0.0", "");
    f.package("app", "app", "1.0.0", "matrix = '1'");
    f.run("app", &["lock", "--native", "--offline"]);
    let path = f.0.path().join("app/u.lock");
    let lock = f.lock();
    let pin = lock.managed("matrix").unwrap();
    let checksum = pin.source.checksum().unwrap();
    let original = fs::read_to_string(&path).unwrap();
    let mut duplicate = lock.clone();
    duplicate.package.push(pin.clone());
    let mut forged = lock.clone();
    let item = forged
        .package
        .iter_mut()
        .find(|p| p.name == "matrix")
        .unwrap();
    item.version = Some("1.0.1".into());
    for text in [
        original.replace(checksum, &format!("../{}", "a".repeat(61))),
        toml::to_string(&duplicate).unwrap(),
        toml::to_string(&forged).unwrap(),
    ] {
        fs::write(&path, &text).unwrap();
        let result = f.command("app", &["sync", "--native", "--locked", "--offline"]);
        assert!(!result.ok && !result.err.is_empty(), "{}", result.err);
        assert!(!f.0.path().join("app/.u/packages").exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
    fs::write(&path, original).unwrap();
    f.run("app", &["sync", "--native", "--frozen"]);
}

#[cfg(unix)]
#[test]
fn a_managed_source_directory_cannot_be_redirected_to_a_sibling() {
    let f = Fixture::new();
    f.release("matrix", "1.0.0", "");
    f.package("app", "app", "1.0.0", "matrix = '1'");
    f.run("app", &["sync", "--native", "--offline"]);
    let lock = f.lock();
    let hash = lock.managed("matrix").unwrap().source.checksum().unwrap();
    let dir = f.0.path().join("app/.u/packages").join(hash);
    let sibling = f.0.path().join("moved-release");
    fs::rename(&dir, &sibling).unwrap();
    std::os::unix::fs::symlink(&sibling, &dir).unwrap();
    for args in [&["sync", "--native", "--frozen"][..], &["check"]] {
        let result = f.command("app", args);
        assert!(!result.ok && !result.err.is_empty(), "{}", result.err);
    }
    assert_eq!(f.lock(), lock);
    assert_eq!(
        fs::read_to_string(sibling.join("src/lib.u")).unwrap(),
        "pub let value: int = 42\n"
    );
}

#[cfg(unix)]
#[test]
fn static_and_no_sync_imports_reject_a_redirected_library_file() {
    let f = Fixture::new();
    f.release("matrix", "1.0.0", "");
    f.package("app", "app", "1.0.0", "matrix = '1'");
    fs::write(
        f.0.path().join("app/src/main.u"),
        "use matrix\nprint(matrix.value)\n",
    )
    .unwrap();
    f.run("app", &["sync", "--native", "--offline"]);
    assert_eq!(f.run("app", &["run", "--no-sync"]), "42\n");
    let lock = f.lock();
    let hash = lock.managed("matrix").unwrap().source.checksum().unwrap();
    let library =
        f.0.path()
            .join("app/.u/packages")
            .join(hash)
            .join("src/lib.u");
    let moved = f.0.path().join("other.u");
    fs::rename(&library, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, library).unwrap();
    for args in [&["check"][..], &["run", "--no-sync"]] {
        let result = f.command("app", args);
        assert!(
            !result.ok && result.err.contains("redirected"),
            "{}",
            result.err
        );
        assert!(result.out.is_empty());
    }
    assert_eq!(f.lock(), lock);
}

#[test]
fn a_relative_git_entry_is_diagnosed_before_using_the_callers_directory() {
    let f = Fixture::new();
    f.package("app", "app", "1.0.0", "matrix = { git = '../matrix' }");
    for dir in ["app", "app/src"] {
        for args in [&["check"][..], &["sync", "--native", "--offline"]] {
            let result = f.command(dir, args);
            // The diagnostic renderer wraps at different words depending
            // on the length of the system temporary directory.
            let message = result
                .err
                .split_whitespace()
                .filter(|word| !matches!(*word, "│" | "|"))
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                !result.ok
                    && message.contains("use an absolute Git path or URL")
                    && message.contains("ulang add --git DIRECTORY"),
                "{}",
                result.err
            );
        }
    }
    assert!(!f.0.path().join("app/u.lock").exists());
}
