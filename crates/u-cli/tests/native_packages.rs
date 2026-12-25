//! Real CLI workflows. Each test owns every project, registry and cache it sees.
//! There is no global registry, network access, Python tool or Git prerequisite.
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::TempDir;
use u_project::package::{Lock, Manifest, Origin};

struct Workspace(TempDir);

impl Workspace {
    fn new() -> Self {
        let temp = tempfile::Builder::new()
            .prefix("U project packages ")
            .tempdir()
            .unwrap();
        let ws = Self(temp);
        fs::create_dir(ws.path("registry")).unwrap();
        fs::create_dir(ws.path("cache")).unwrap();
        ws
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.path().join(relative)
    }

    fn write(&self, file: &str, source: &str) {
        fs::write(self.path(file), source).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.path(file)).unwrap()
    }

    fn manifest(&self, root: &str) -> Manifest {
        let file = format!("{root}/u.toml");
        Manifest::parse(&self.path(&file), &self.read(&file)).unwrap()
    }

    fn lock(&self, root: &str) -> Lock {
        let file = format!("{root}/u.lock");
        Lock::parse(&self.path(&file), &self.read(&file)).unwrap()
    }

    fn snapshot(&self, root: &str) -> [String; 2] {
        ["u.toml", "u.lock"].map(|file| self.read(&format!("{root}/{file}")))
    }

    fn command(&self, root: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ulang"))
            .args(args)
            .current_dir(self.path(root))
            .env("ULANG_CACHE_DIR", self.path("cache"))
            .env("ULANG_REGISTRY", self.path("registry"))
            .env("ULANG_UV", self.path("no-uv-for-native-projects"))
            .env("UV_OFFLINE", "1")
            .env("NO_COLOR", "1")
            .env_remove("ULANG_EPHEMERAL")
            .env_remove("ULANG_PYTHON_ENV")
            .env_remove("ULANG_WORKSPACE_ROOT")
            .env_remove("VIRTUAL_ENV")
            .env_remove("PYTHONPATH")
            .output()
            .unwrap()
    }

    fn run(&self, root: &str, args: &[&str]) -> String {
        let out = self.command(root, args);
        assert!(out.status.success(), "in {root}: ulang {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
    }

    fn reject(&self, root: &str, args: &[&str]) -> String {
        let out = self.command(root, args);
        assert!(
            !out.status.success(),
            "in {root}: expected ulang {args:?} to fail: {out:?}"
        );
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !error.is_empty() && !error.contains("panicked at"),
            "ulang {args:?}: {out:?}"
        );
        error.into_owned()
    }
}

#[test]
fn new_application_and_hyphenated_library_work_out_of_the_box() {
    let ws = Workspace::new();
    ws.run("", &["new", "app"]);
    let manifest = ws.manifest("app");
    assert_eq!(manifest.package.name, "app");
    assert_eq!(manifest.package.version.as_deref(), Some("0.1.0"));
    assert!(ws.path("app/src/main.u").is_file());
    assert!(ws.path("app/tests/main.u").is_file());
    assert!(!ws.path("app/pyproject.toml").exists());
    ws.run("app", &["check"]);
    assert_eq!(ws.run("app", &["run"]), "Hello from U!\n");
    ws.run("app", &["test"]);

    ws.run(
        "",
        &[
            "new",
            "--lib",
            "library with spaces",
            "--name",
            "vector-tools",
        ],
    );
    assert!(ws.path("library with spaces/src/lib.u").is_file());
    assert!(!ws.path("library with spaces/src/main.u").exists());
    assert!(
        ws.read("library with spaces/tests/lib.u")
            .contains("use vector_tools")
    );
    ws.run("library with spaces", &["check"]);
    ws.run("library with spaces", &["test"]);

    ws.reject("", &["new", "Invalid"]);
    assert!(!ws.path("Invalid").exists());
    ws.reject("", &["new", "bad", "--lib", "--bin"]);
    assert!(!ws.path("bad").exists());
}

#[test]
fn init_preserves_existing_code_tests_and_ignores_and_bare_writes_only_metadata() {
    let ws = Workspace::new();
    fs::create_dir_all(ws.path("existing/src")).unwrap();
    fs::create_dir(ws.path("existing/tests")).unwrap();
    let files = [
        ("existing/src/main.u", "print(42)\n"),
        ("existing/tests/main.u", "assert(42 == 42)\n"),
        ("existing/.gitignore", "local-output/\n"),
    ];
    for (file, text) in files {
        ws.write(file, text);
    }
    ws.reject("", &["new", "existing"]);
    assert!(!ws.path("existing/u.toml").exists());
    ws.run("existing", &["init"]);
    let original = ws.read("existing/u.toml");
    ws.reject("existing", &["init", "--name", "replacement"]);
    assert_eq!(ws.read("existing/u.toml"), original);
    for (file, text) in files {
        assert_eq!(ws.read(file), text);
    }
    assert_eq!(ws.run("existing", &["run"]), "42\n");

    fs::create_dir(ws.path("scripts")).unwrap();
    ws.write("scripts/hello.u", "print(17)\n");
    ws.run("", &["init", "--bare", "scripts"]);
    assert_eq!(ws.manifest("scripts").package.name, "scripts");
    for generated in ["src", "tests", ".gitignore", "pyproject.toml", ".venv"] {
        assert!(!ws.path("scripts").join(generated).exists());
    }
    assert_eq!(ws.run("scripts", &["run", "hello.u"]), "17\n");
}

#[test]
fn path_alias_uses_the_live_library_and_remove_preserves_unrelated_manifest_edits() {
    let ws = Workspace::new();
    ws.run("", &["new", "app"]);
    ws.run("", &["new", "lib", "--lib", "--name", "arithmetic"]);
    ws.write("lib/src/lib.u", "pub fn value() -> int { 41 }\n");
    ws.write("app/u.toml", "[package]\nname = 'app' # keep this comment\nversion = '0.2.0'\nauthors = ['A']\n\n[dependencies]\n");
    ws.run("app", &["add", "--path", "../lib", "--name", "my-math"]);
    let manifest = ws.manifest("app");
    let dep = &manifest.dependencies["my-math"];
    assert_eq!(
        ws.path("app")
            .join(dep.path.as_ref().unwrap())
            .canonicalize()
            .unwrap(),
        ws.path("lib").canonicalize().unwrap()
    );
    assert!(!dep.path.as_ref().unwrap().is_absolute());
    ws.write(
        "app/src/main.u",
        "use my_math\nprint(my_math.value() + 1)\n",
    );
    ws.write(
        "app/tests/main.u",
        "use my_math\nassert(my_math.value() == 41)\n",
    );
    ws.run("app", &["check"]);
    assert_eq!(ws.run("app", &["run", "--locked"]), "42\n");
    ws.run("app", &["test", "--locked"]);
    let old_lock = ws.read("app/u.lock");
    ws.write("lib/src/lib.u", "pub fn value() -> int { 99 }\n");
    assert_eq!(ws.run("app", &["run", "--no-sync"]), "100\n");
    assert_eq!(ws.run("app", &["run", "--locked"]), "100\n");
    assert_eq!(ws.read("app/u.lock"), old_lock);

    ws.run("app", &["remove", "--native", "my-math"]);
    let manifest = ws.manifest("app");
    assert!(manifest.dependencies.is_empty());
    assert_eq!(manifest.package.authors, ["A"]);
    assert!(ws.read("app/u.toml").contains("# keep this comment"));
    assert!(
        !ws.lock("app")
            .package
            .iter()
            .any(|p| p.name == "arithmetic")
    );
    assert!(ws.path("lib/src/lib.u").exists());
    assert!(!ws.path("app/pyproject.toml").exists());
}

#[test]
fn only_direct_development_dependencies_participate_in_the_project() {
    let ws = Workspace::new();
    ws.run("", &["new", "app"]);
    ws.run("", &["new", "--lib", "lib"]);
    ws.run("", &["new", "--lib", "test-utils"]);
    ws.run("lib", &["add", "--path", "../test-utils", "--dev"]);
    let library = ws.manifest("lib");
    assert!(library.dev_dependencies.contains_key("test-utils"));
    assert!(library.dependencies.is_empty());
    ws.write(
        "lib/tests/lib.u",
        "use test_utils\nassert(test_utils.add(1, 2) == 3)\n",
    );
    ws.run("lib", &["test"]);

    ws.run("app", &["add", "--path", "../lib"]);
    assert!(
        !ws.lock("app")
            .package
            .iter()
            .any(|p| p.name == "test-utils")
    );
    ws.run(
        "app",
        &[
            "add",
            "--dev",
            "--path",
            "../test-utils",
            "--name",
            "fixtures",
        ],
    );
    ws.write(
        "app/tests/main.u",
        "use fixtures\nassert(fixtures.add(19, 23) == 42)\n",
    );
    ws.run("app", &["test"]);
    ws.run("app", &["remove", "--native", "fixtures", "--dev"]);
    let app = ws.manifest("app");
    assert!(app.dev_dependencies.is_empty());
    assert!(app.dependencies.contains_key("lib"));
    assert!(
        !ws.lock("app")
            .package
            .iter()
            .any(|p| p.name == "test-utils")
    );
}

#[test]
fn failed_path_edits_do_not_leave_a_cycle_or_damage_the_previous_lock() {
    let ws = Workspace::new();
    for name in ["alpha", "beta"] {
        ws.run("", &["new", "--lib", name]);
    }
    ws.run("alpha", &["add", "--path", "../beta"]);
    ws.run("beta", &["lock"]);
    let before = ws.snapshot("beta");
    let failure = ws.reject("beta", &["add", "--path", "../alpha"]);
    assert!(failure.contains("cycl"), "{failure}");
    assert_eq!(ws.snapshot("beta"), before);
    ws.reject("beta", &["add", "--path", "../missing"]);
    assert_eq!(ws.snapshot("beta"), before);
    ws.reject("beta", &["add", "--path", "../alpha", "--name", "BadAlias"]);
    assert_eq!(ws.snapshot("beta"), before);
    ws.run("beta", &["test"]);
    ws.run("alpha", &["sync", "--locked"]);
}

#[test]
fn a_preview_and_failed_batch_are_atomic_even_when_the_first_name_is_valid() {
    let ws = Workspace::new();
    ws.run("", &["new", "app"]);
    ws.run("", &["new", "--lib", "lib"]);
    ws.run("app", &["lock"]);
    let clean = ws.snapshot("app");
    ws.run("app", &["add", "--path", "../lib", "--dry-run"]);
    assert_eq!(ws.snapshot("app"), clean);
    ws.run("app", &["add", "--path", "../lib"]);
    let installed = ws.snapshot("app");
    ws.run("app", &["remove", "--native", "lib", "--dry-run"]);
    ws.reject("app", &["remove", "--native", "lib", "missing"]);
    ws.reject("app", &["remove", "--native", "--dev", "lib"]);
    assert_eq!(ws.snapshot("app"), installed);
    ws.run("app", &["sync", "--check"]);
}

#[cfg(unix)]
#[test]
fn package_edits_refuse_linked_metadata_and_preserve_the_target() {
    use std::os::unix::fs::symlink;
    let ws = Workspace::new();
    ws.run("", &["new", "app"]);
    ws.run("", &["new", "--lib", "lib"]);
    ws.run("app", &["lock"]);
    let before = ws.snapshot("app");
    fs::rename(ws.path("app/u.lock"), ws.path("outside.lock")).unwrap();
    symlink(ws.path("outside.lock"), ws.path("app/u.lock")).unwrap();
    ws.reject("app", &["add", "--path", "../lib"]);
    assert_eq!(ws.snapshot("app"), before);
    assert!(ws.path("app/u.lock").is_symlink());
    assert_eq!(ws.read("outside.lock"), before[1]);
}

#[test]
fn versions_and_locks_are_reproducible_after_edits_and_reordered_adds() {
    let ws = Workspace::new();
    ws.run("", &["new", "app"]);
    for name in ["zeta", "alpha"] {
        ws.run("", &["new", "--lib", name]);
        ws.run("app", &["add", "--path", &format!("../{name}")]);
    }
    let canonical = ws.read("app/u.lock");
    assert!(!canonical.contains("U project packages "));
    ws.run("", &["lock", "--manifest-path", "app/u.toml", "--check"]);
    for name in ["alpha", "zeta"] {
        ws.run("app", &["remove", "--native", name]);
    }
    for path in ["../alpha", "../zeta"] {
        ws.run("app", &["add", "--path", path]);
    }
    assert_eq!(ws.read("app/u.lock"), canonical);
    for (change, expected) in [
        ("patch", "0.1.1"),
        ("minor", "0.2.0"),
        ("major", "1.0.0"),
        ("1.2.3", "1.2.3"),
    ] {
        ws.run("app", &["version", change]);
        assert_eq!(
            ws.manifest("app").package.version.as_deref(),
            Some(expected)
        );
        assert!(ws.run("app", &["version"]).contains(expected));
    }
    let before = ws.snapshot("app");
    ws.reject("app", &["version", "bad-version"]);
    assert_eq!(ws.snapshot("app"), before);
    ws.run("app", &["lock"]);
    let locked = ws.lock("app");
    let root = locked
        .package
        .iter()
        .find(|p| matches!(&p.source, Origin::Path { path } if path == "."))
        .unwrap();
    assert_eq!(root.version.as_deref(), Some("1.2.3"));

    ws.write(
        "app/u.toml",
        &ws.read("app/u.toml").replace("1.2.3", "0.1.0"),
    );
    let stale = ws.snapshot("app");
    ws.reject("app", &["lock", "--check"]);
    ws.reject("app", &["sync", "--locked"]);
    assert_eq!(ws.snapshot("app"), stale);
    ws.run("", &["lock", "--project", "app"]);
    assert_eq!(ws.read("app/u.lock"), canonical);
}

#[test]
fn registry_no_sync_then_install_and_failed_add_keep_the_previous_program_usable() {
    let ws = Workspace::new();
    ws.run("", &["new", "--lib", "arithmetic"]);
    ws.run("arithmetic", &["version", "1.2.3"]);
    ws.run("arithmetic", &["publish"]);
    ws.run("", &["new", "app"]);
    ws.run(
        "app",
        &[
            "add",
            "--native",
            "arithmetic@^1",
            "--name",
            "calc",
            "--no-sync",
        ],
    );
    let lock = ws.lock("app");
    let release = lock.managed("arithmetic").unwrap();
    assert_eq!(release.version.as_deref(), Some("1.2.3"));
    let package = ws
        .path("app/.u/packages")
        .join(release.source.checksum().unwrap());
    assert!(!package.exists());
    ws.write("app/src/main.u", "use calc\nprint(calc.add(40, 2))\n");
    ws.run("app", &["lock", "--check"]);
    ws.reject("app", &["sync", "--check"]);
    ws.reject("app", &["check"]);
    assert!(ws.reject("app", &["run", "--no-sync"]).contains("sync"));
    assert!(!package.exists());

    let before = ws.snapshot("app");
    ws.run("app", &["sync", "--locked"]);
    assert!(package.join("src/lib.u").is_file());
    assert_eq!(ws.run("app", &["run", "--no-sync"]), "42\n");
    ws.run("app", &["check"]);
    ws.reject("app", &["add", "--native", "no-such-package@^1"]);
    assert_eq!(ws.snapshot("app"), before);
    assert_eq!(ws.run("app", &["run", "--locked"]), "42\n");
    assert!(!ws.path("app/pyproject.toml").exists());
}

#[path = "native_packages/resolution.rs"]
mod resolution;
