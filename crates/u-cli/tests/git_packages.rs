//! Exercise the shipped CLI with isolated local Git repositories. No server,
//! credentials, shell scripts, existing Git configuration or network required.
mod common;

use common::{cli, cli_with_env};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;
use u_project::package::{Lock, Origin};
use url::Url;

struct Workspace {
    root: TempDir,
    source: PathBuf,
    app: PathBuf,
}

impl Workspace {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("U Git test ")
            .tempdir()
            .unwrap();
        let app = root.path().join("app");
        let source = root.path().join("local source");
        fs::create_dir_all(source.join("src")).unwrap();
        let created = cli(root.path(), &["new", "app"]);
        assert!(created.ok, "{}", created.err);
        fs::write(source.join("u.toml"), "[package]\nname = \"mathkit\"\n").unwrap();
        fs::write(app.join("src/main.u"), "use calc\nprint(calc.n)\n").unwrap();
        let ws = Self { root, source, app };
        ws.git(&["init", "--quiet", "--template="]);
        ws.git(&["symbolic-ref", "HEAD", "refs/heads/release/stable"]);
        ws.commit(1);
        ws.git(&["tag", "-a", "v1", "-m", "first release"]);
        ws
    }

    fn git(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        for (key, _) in env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(key);
            }
        }
        let output = cmd
            .current_dir(&self.source)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.path().join("no-config"))
            .env("GIT_ALLOW_PROTOCOL", "file")
            .args([
                "-c",
                "user.name=U test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, value: u32) -> String {
        fs::write(
            self.source.join("src/lib.u"),
            format!("pub let n = {value}\n"),
        )
        .unwrap();
        self.git(&["add", "src", "u.toml"]);
        self.git(&["commit", "-qm", "revision"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn invoke(&self, args: &[&str], success: bool) -> String {
        let cache = self.root.path().join("cache");
        let registry = self.root.path().join("registry");
        let disabled = self.root.path().join("unused");
        let result = cli_with_env(
            &self.app,
            args,
            &[],
            &[
                ("ULANG_CACHE_DIR", &cache),
                ("ULANG_REGISTRY", &registry),
                ("ULANG_UV", &disabled),
                ("ULANG_EPHEMERAL", Path::new("0")),
                // The caller's Git environment must never select the object store.
                ("GIT_DIR", &disabled),
                ("GIT_WORK_TREE", &disabled),
                ("GIT_INDEX_FILE", &disabled),
            ],
        );
        assert_eq!(
            result.ok, success,
            "ulang {args:?}\n{}\n{}",
            result.out, result.err
        );
        if success { result.out } else { result.err }
    }

    fn run(&self, args: &[&str]) -> String {
        self.invoke(args, true)
    }

    fn metadata(&self) -> [String; 2] {
        ["u.toml", "u.lock"].map(|p| fs::read_to_string(self.app.join(p)).unwrap())
    }

    fn pin(&self, expected_ref: &str, expected_id: &str) -> String {
        let path = self.app.join("u.lock");
        let lock = Lock::parse(&path, &fs::read_to_string(&path).unwrap()).unwrap();
        let package = lock.managed("mathkit").unwrap();
        assert_eq!(package.version.as_deref(), Some("0.0.0"));
        let Origin::Git {
            reference,
            commit,
            sha256,
            ..
        } = &package.source
        else {
            panic!("expected pinned Git source");
        };
        assert_eq!(reference, expected_ref);
        assert_eq!(commit, expected_id);
        sha256.clone()
    }
}

#[test]
fn branch_is_pinned_until_refresh_and_failed_updates_keep_the_previous_program() {
    let ws = Workspace::new();
    let initial = ws.git(&["rev-parse", "HEAD"]);
    ws.run(&[
        "add",
        "--git",
        "../local source",
        "--branch",
        "release/stable",
        "--name",
        "calc",
        "--offline",
    ]);
    let first = ws.pin("refs/heads/release/stable", &initial);
    let before = ws.metadata();
    assert_eq!(ws.run(&["run", "--locked", "--offline"]), "1\n");
    let next = ws.commit(2);
    fs::write(ws.source.join("src/lib.u"), "pub let n = 99\n").unwrap();
    ws.run(&["lock", "--native", "--check"]);
    ws.run(&["sync", "--native", "--offline"]);
    ws.run(&["update", "--native", "calc", "--offline", "--dry-run"]);
    assert_eq!(ws.metadata(), before);
    assert_eq!(ws.run(&["run", "--locked", "--offline"]), "1\n");
    ws.run(&["update", "--native", "calc", "--offline"]);
    let second = ws.pin("refs/heads/release/stable", &next);
    assert_ne!(first, second);
    assert_eq!(ws.run(&["run", "--locked", "--offline"]), "2\n");
    let pinned = ws.metadata();
    let installed = fs::read(ws.app.join(".u/installed")).unwrap();
    fs::write(
        ws.source.join("u.toml"),
        "[package]\nname = \"mathkit\"\n[dependencies]\nlocal = { path = \"../app\" }\n",
    )
    .unwrap();
    ws.commit(3);
    let err = ws.invoke(&["update", "--native", "calc", "--offline"], false);
    assert!(err.contains("local path"), "{err}");
    assert_eq!(ws.metadata(), pinned);
    assert_eq!(fs::read(ws.app.join(".u/installed")).unwrap(), installed);
    assert_eq!(ws.run(&["run", "--locked", "--offline"]), "2\n");
}

#[test]
fn tagged_file_url_restores_offline_from_cache_or_vendor_with_the_source_gone() {
    let ws = Workspace::new();
    let first = ws.git(&["rev-parse", "HEAD"]);
    ws.commit(2);
    let url = Url::from_file_path(&ws.source).unwrap();
    ws.run(&[
        "add",
        "--git",
        url.as_str(),
        "--tag",
        "v1",
        "--name",
        "calc",
        "--offline",
        "--no-sync",
    ]);
    let hash = ws.pin("refs/tags/v1", &first);
    let metadata = ws.metadata();
    let packages = ws.app.join(".u/packages");
    assert!(!packages.join(&hash).exists());
    fs::rename(&ws.source, ws.root.path().join("unavailable")).unwrap();
    ws.invoke(&["sync", "--native", "--check"], false);
    ws.run(&["sync", "--native", "--offline", "--locked"]);
    assert_eq!(ws.run(&["run", "--locked", "--offline"]), "1\n");
    ws.run(&["vendor", "../vendor", "--offline"]);
    assert!(ws.root.path().join(format!("vendor/{hash}.upkg")).is_file());
    fs::rename(&packages, ws.root.path().join("old installation")).unwrap();
    fs::rename(
        ws.root.path().join("cache"),
        ws.root.path().join("old cache"),
    )
    .unwrap();
    ws.invoke(&["sync", "--native", "--offline", "--locked"], false);
    assert_eq!(ws.metadata(), metadata);
    assert!(!packages.join(&hash).exists());
    ws.run(&[
        "sync",
        "--native",
        "--offline",
        "--vendor",
        "../vendor",
        "--locked",
    ]);
    assert_eq!(ws.run(&["run", "--locked", "--offline"]), "1\n");
    assert_eq!(ws.metadata(), metadata);
}

#[test]
fn abbreviated_revision_uses_the_exact_commit_and_tampering_is_detected() {
    let ws = Workspace::new();
    let first = ws.git(&["rev-parse", "HEAD"]);
    ws.commit(2);
    let short = &first[..10];
    ws.run(&[
        "add",
        "--git",
        "../local source",
        "--rev",
        short,
        "--name",
        "calc",
        "--offline",
    ]);
    let hash = ws.pin(short, &first);
    let metadata = ws.metadata();
    assert_eq!(ws.run(&["run", "--locked", "--offline"]), "1\n");
    for bad in [
        vec![
            "add",
            "--git",
            "../local source",
            "--tag",
            "missing",
            "--offline",
        ],
        vec![
            "add",
            "--git",
            "../local source",
            "--branch",
            "a:b",
            "--offline",
        ],
        vec![
            "add",
            "--git",
            "https://secret@example.invalid/project",
            "--offline",
        ],
        vec!["add", "--git", "ext::unsupported", "--offline"],
    ] {
        let error = ws.invoke(&bad, false);
        assert!(!error.contains("secret"));
        assert_eq!(ws.metadata(), metadata);
    }
    fs::write(
        ws.app.join(".u/packages").join(hash).join("src/lib.u"),
        "pub let n = 0\n",
    )
    .unwrap();
    let error = ws.invoke(&["run", "--locked", "--offline"], false);
    assert!(error.contains("checksum"), "{error}");
    assert_eq!(ws.metadata(), metadata);
}

#[test]
fn an_exact_commit_can_be_added_again_from_cache_but_never_from_another_url() {
    let ws = Workspace::new();
    let commit = ws.git(&["rev-parse", "HEAD"]);
    ws.run(&["add", "--git", "../local source", "--name", "calc"]);
    let hash = ws.pin("HEAD", &commit);
    fs::rename(&ws.source, ws.root.path().join("moved")).unwrap();
    // Even the original repository directory is unavailable.
    fs::create_dir(ws.root.path().join("other")).unwrap();
    ws.run(&["remove", "--native", "calc"]);
    fs::rename(ws.app.join(".u/packages"), ws.app.join(".u/first")).unwrap();
    let add = |url| {
        ws.invoke(
            &[
                "add",
                "--git",
                url,
                "--rev",
                &commit,
                "--offline",
                "--name",
                "calc",
            ],
            url == "../local source",
        )
    };
    add("../other");
    add("../local source");
    assert_eq!(ws.pin(&commit, &commit), hash);
    assert_eq!(ws.run(&["run", "--locked", "--offline"]), "1\n");
}

#[test]
fn offline_remote_ref_uses_a_verified_snapshot_without_contacting_git() {
    use sha2::{Digest, Sha256};
    let ws = Workspace::new();
    let commit = ws.git(&["rev-parse", "HEAD"]);
    ws.run(&[
        "add",
        "--git",
        "../local source",
        "--branch",
        "release/stable",
        "--name",
        "calc",
    ]);
    let hash = ws.pin("refs/heads/release/stable", &commit);
    ws.run(&["remove", "--native", "calc"]);
    // Seed an offline URL index with a genuine local Git snapshot. No server,
    // credentials, or network access is needed to test this code path.
    let cache = ws.root.path().join("cache/git-v1");
    let url = "https://example.invalid/org/demo.git";
    let index = cache.join(format!("{:x}", Sha256::digest(url.as_bytes())));
    let original = fs::read_dir(&cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::rename(original, &index).unwrap();
    let args = [
        "add",
        "--git",
        url,
        "--branch",
        "release/stable",
        "--offline",
        "--name",
        "calc",
    ];
    ws.run(&args);
    assert_eq!(ws.pin("refs/heads/release/stable", &commit), hash);
    assert_eq!(ws.run(&["run", "--locked", "--offline"]), "1\n");
    ws.run(&["remove", "--native", "calc"]);
    fs::write(index.join(&commit), "invalid").unwrap();
    assert!(ws.invoke(&args, false).contains("invalid checksum"));
}
