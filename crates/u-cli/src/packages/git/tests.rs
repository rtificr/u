use super::*;
use tempfile::{TempDir, tempdir};

#[test]
fn urls_do_not_allow_arbitrary_transports_or_credentials() {
    for url in [
        "https://example.org/org/pkg.git",
        "ssh://git@example.org:2222/org/pkg.git",
        "ssh://example.org/org/pkg.git",
        "git@example.org:org/pkg.git",
    ] {
        assert_eq!(normalize(url).unwrap(), url);
        remote(url).unwrap();
    }
    for url in [
        "git@local",
        "git@folder/repo",
        "./local",
        "file:///",
        "FILE:///",
    ] {
        assert!(remote(url).is_err(), "{url}");
    }
    for url in [
        "",
        "--upload-pack=command",
        "ext::command",
        "remote::path",
        "http://example.org/project",
        "git://example.org/project",
        "file://example.org/project",
        "https://secret@example.org/repo",
        "https://u:secret@example.org/repo",
        "https://example.org/repo?token=secret",
        "https://example.org/repo#secret",
        "ssh://u:secret@example.org/repo",
        "ssh://-oProxyCommand=bad/repo",
        "ssh://git@%2doProxyCommand=bad/repo",
        "ssh://git@example.org/%00bad",
        "ssh://git@example.org/-o",
        "git@-oProxyCommand=bad:pkg",
        "git@example.org::command",
        "git@example.org:pkg\ninjected",
        "git@example.org:pkg;command",
    ] {
        let err = normalize(url).unwrap_err();
        assert!(!err.to_string().contains("secret"));
        assert!(remote(url).is_err());
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let git = Git {
        dir,
        protocol: "file",
    };
    let out = git
        .command(args)
        .env("GIT_AUTHOR_NAME", "U tests")
        .env("GIT_AUTHOR_EMAIL", "tests@example.invalid")
        .env("GIT_COMMITTER_NAME", "U tests")
        .env("GIT_COMMITTER_EMAIL", "tests@example.invalid")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn repository() -> (TempDir, std::path::PathBuf) {
    let dir = tempdir().unwrap();
    let repo = dir.path().join("source with spaces");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "--template="]);
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    fs::create_dir_all(repo.join("src/lib")).unwrap();
    fs::write(
        repo.join("u.toml"),
        "[package]\nname = \"demo\"\n[dev-dependencies]\nlocal = { path = \"../private-tests\" }\n",
    )
    .unwrap();
    fs::write(repo.join("src/lib/math.u"), "pub let n = 1\n").unwrap();
    fs::write(repo.join("src/lib/helper.py"), "raise RuntimeError()\n").unwrap();
    fs::write(repo.join("README.md"), "test\n").unwrap();
    fs::write(repo.join(".env"), "private-data").unwrap();
    fs::create_dir_all(repo.join("src/local")).unwrap();
    fs::write(repo.join("src/local/auth.py"), "private-data").unwrap();
    fs::write(repo.join("src/local/pyvenv.cfg"), "").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "initial"]);
    (dir, repo)
}

#[test]
fn git_sources_are_exact_snapshots_of_committed_files() {
    let (temp, repo) = repository();
    let one = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["tag", "-a", "v1", "-m", "release"]);
    git(&repo, &["branch", "stable/one"]);
    fs::write(repo.join("src/lib/math.u"), "pub let n = 2\n").unwrap();
    git(&repo, &["commit", "-qam", "second"]);
    let two = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("src/lib/math.u"), "uncommitted change").unwrap();
    let raw = repo.to_str().unwrap();
    let url = Url::from_file_path(&repo).unwrap().to_string();
    assert!(normalize(&url).unwrap().contains("%20"));
    for (source, reference, commit, value) in [
        (raw, "HEAD", &two, 2),
        (&url, "refs/heads/stable/one", &one, 1),
        (raw, "refs/tags/v1", &one, 1),
        (raw, &one, &one, 1),
        (raw, &one.to_ascii_uppercase(), &one, 1),
        (raw, &one[..10], &one, 1),
        (raw, &two[..10].to_ascii_uppercase(), &two, 2),
    ] {
        let (id, pkg) = fetch(source, reference).unwrap();
        assert_eq!(&id, commit);
        assert_eq!(pkg.name, "demo");
        assert!(pkg.manifest().unwrap().contains("[dev-dependencies]"));
        assert_eq!(pkg.version, semver::Version::new(0, 0, 0));
        let bytes = std::str::from_utf8(&pkg.bytes).unwrap();
        assert!(!bytes.contains("private-data"));
        let out = tempdir().unwrap();
        let dest = out.path().join("snapshot");
        pkg.extract(&dest).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("src/lib/math.u")).unwrap(),
            format!("pub let n = {value}\n")
        );
        assert!(dest.join("src/lib/helper.py").is_file());
        assert_eq!(registry::snapshot(&dest).unwrap().bytes, pkg.bytes);
    }
    let bare = temp.path().join("bare with spaces.git");
    git(
        &repo,
        &[
            "clone",
            "--quiet",
            "--bare",
            "--no-local",
            "--",
            ".",
            bare.to_str().unwrap(),
        ],
    );
    assert_eq!(fetch(bare.to_str().unwrap(), "HEAD").unwrap().0, two);
}

#[test]
fn sha256_repositories_can_be_pinned_by_commit() {
    let dir = tempdir().unwrap();
    let repo = Git {
        dir: dir.path(),
        protocol: "file",
    };
    if !repo
        .command(&["init", "--quiet", "--template=", "--object-format=sha256"])
        .status()
        .unwrap()
        .success()
    {
        // Older system Git releases do not support SHA-256 repositories.
        return;
    }
    fs::write(dir.path().join("u.toml"), "[package]\nname = \"demo\"\n").unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.u"), "pub let n = 1\n").unwrap();
    git(dir.path(), &["add", "src", "u.toml"]);
    git(dir.path(), &["commit", "-qm", "initial"]);
    let id = git(dir.path(), &["rev-parse", "HEAD"]);
    assert_eq!(id.len(), 64);
    assert_eq!(fetch(dir.path().to_str().unwrap(), &id).unwrap().0, id);
}

#[test]
fn invalid_references_and_ambiguous_expressions_are_rejected() {
    let (_temp, repo) = repository();
    for reference in [
        "",
        "--upload-pack=command",
        "HEAD~1",
        "refs/heads/main:refs/heads/foo",
        "refs/heads/-option",
        "refs/heads/*",
        "refs/heads/../main",
        "refs/heads/missing",
        "refs/tags/v1^{commit}",
        "abcdef",
        "abcdef0000000000",
    ] {
        assert!(
            fetch(repo.to_str().unwrap(), reference).is_err(),
            "{reference}"
        );
    }
}

#[cfg(unix)]
#[test]
fn symlinked_git_sources_are_rejected_without_checkout() {
    let (_temp, repo) = repository();
    std::os::unix::fs::symlink("../../private", repo.join("src/link.u")).unwrap();
    git(&repo, &["add", "src/link.u"]);
    git(&repo, &["commit", "-qm", "symlink"]);
    let error = fetch(repo.to_str().unwrap(), "HEAD").unwrap_err();
    assert!(error.to_string().contains("symlink"));
}
