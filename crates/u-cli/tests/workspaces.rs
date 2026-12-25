//! Workspaces share the same project commands as a standalone package.
mod common;
use common::{cli, cli_with_env, cli_with_stdin};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn run(root: &Path, args: &[&str]) -> String {
    let output = cli(root, args);
    assert!(output.ok, "ulang {args:?}: {}", output.err);
    output.out
}

fn fail(root: &Path, args: &[&str]) -> String {
    // Test the actual paths and repair instructions. The graphical renderer
    // can break a path at any slash depending on the temporary directory.
    let output = cli_with_env(root, args, &[], &[("NO_GRAPHICS", Path::new("1"))]);
    assert!(!output.ok, "unexpected success: ulang {args:?}");
    output.err
}

#[test]
fn workspace_end_to_end_selectors_and_per_member_locks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("suite with spaces");
    run(temp.path(), &["new", "--workspace", "suite with spaces"]);
    assert!(root.join("packages").is_dir());
    assert!(!root.join("src").exists());
    assert_eq!(run(&root, &["workspace", "list", "--json"]), "[]\n");
    assert!(run(&root, &["workspace", "list", "--help"]).contains("--json"));
    assert!(run(&root, &["--workspace", "--help"]).contains("-p NAME"));
    assert!(fail(&root, &["sync", "--offline"]).contains("virtual workspace"));
    assert!(fail(&root, &["--workspace", "check"]).contains("no workspace members"));
    run(&root, &["new", "packages/math-tools", "--lib"]);
    run(&root, &["new", "packages/app"]);
    let app = root.join("packages/app");
    let subdir = root.join("packages/math-tools/src");
    let list = run(&subdir, &["workspace", "list", "--json"]);
    assert_eq!(
        serde_json::from_str::<Value>(&list).unwrap(),
        json!([
            {"name":"app","version":"0.1.0","path":"packages/app"},
            {"name":"math-tools","version":"0.1.0","path":"packages/math-tools"}
        ])
    );
    assert_eq!(
        run(&root, &["workspace"]),
        "app v0.1.0\tpackages/app\nmath-tools v0.1.0\tpackages/math-tools\n"
    );
    run(&root, &["-p", "app", "add", "--path", "../math-tools"]);
    let first = fs::read(app.join("u.lock")).unwrap();
    run(
        &subdir,
        &["-p", "app", "add", "--offline", "--path", "../math-tools"],
    );
    assert_eq!(fs::read(app.join("u.lock")).unwrap(), first);
    fs::write(
        app.join("src/main.u"),
        "use math_tools\nprint(math_tools.add(17, 25))\n",
    )
    .unwrap();
    run(&root, &["--workspace", "sync", "--locked", "--offline"]);
    run(&root, &["--workspace", "check"]);
    run(&root, &["--workspace", "test"]);
    assert_eq!(run(&root, &["--package=app", "run"]), "42\n");
    assert_eq!(
        run(&subdir, &["--package", "app", "run", "--no-sync"]),
        "42\n"
    );
    let stdin = cli_with_stdin(&root, &["-p", "app", "run", "-"], b"print(7 * 6)\n");
    assert!(stdin.ok, "{}", stdin.err);
    assert_eq!(stdin.out, "42\n");
    assert!(app.join("u.lock").is_file());
    assert!(root.join("packages/math-tools/u.lock").is_file());
    assert!(!root.join("u.lock").exists());
    assert!(!root.join(".venv").exists());
    fs::write(app.join("tests/main.u"), "assert(false)\n").unwrap();
    let failure = fail(&root, &["--workspace", "test"]);
    assert!(failure.contains("[app]"), "{failure}");
    assert!(!failure.contains("[math-tools]"), "{failure}");
}

#[test]
fn independent_members_and_exclusions_work_with_a_root_package() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--name", "root"]);
    for name in [
        "apps/client",
        "apps/server",
        "tools/code gen",
        "extra/crates/parser",
    ] {
        if name.contains(' ') {
            run(root, &["new", name, "--name", "code-gen"]);
        } else {
            run(root, &["new", name]);
        }
    }
    fs::create_dir(root.join("apps/scratch")).unwrap();
    fs::write(root.join("apps/README.md"), "No projects here").unwrap();
    let path = root.join("u.toml");
    let manifest = fs::read_to_string(&path).unwrap();
    let workspace = format!(
        "{manifest}\n[workspace]\nmembers=['apps/*','tools/code gen', 'extra/*/parser']\nexclude=['apps/server']\n"
    );
    fs::write(&path, &workspace).unwrap();
    let list = run(root, &["workspace", "list"]);
    assert!(list.contains("root v0.1.0\t.\n"), "{list}");
    assert!(list.contains("client v0.1.0\tapps/client\n"));
    assert!(list.contains("parser v0.1.0\textra/crates/parser\n"));
    assert!(list.contains("code-gen v0.1.0\ttools/code gen\n"));
    assert!(!list.contains("server"));
    assert_eq!(run(root, &["-p", "root", "run"]), "Hello from U!\n");
    assert!(fail(root, &["-p", "server", "run"]).contains("unknown workspace package"));
    fs::write(
        &path,
        workspace.replace("['apps/server']", "['.', 'apps/*']"),
    )
    .unwrap();
    let list = run(
        temp.path(),
        &["workspace", "list", "--project", "apps/client"],
    );
    assert!(!list.contains("root") && !list.contains("apps/"));
    assert!(list.contains("code-gen"));
}

#[test]
fn workspace_creation_preserves_existing_projects_and_rejects_unsafe_or_ambiguous_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--workspace"]);
    let config = root.join("u.toml");
    let original = fs::read_to_string(&config).unwrap();
    fail(root, &["init", "--workspace"]);
    fail(root, &["new", ".", "--workspace"]);
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
    run(root, &["new", "packages/example"]);
    for args in [
        &["--workspace", "publish"][..],
        &["--workspace", "run"],
        &["--workspace", "-p", "example", "test"],
        &["--workspace", "sync", "--project", "packages/example"],
        &["-p", "example", "lock", "--manifest-path=../u.toml"],
        &["-p", "../example", "test"],
        &["--package=bad:name", "test"],
        &["--package"],
        &["-p", "example"],
    ] {
        fail(root, args);
    }
    for pattern in [
        "../etc",
        "/tmp",
        "packages/..",
        "*/*foo",
        "**",
        "packages//foo",
        ".u/packages/*",
        "C:/windows",
        r"..\other",
    ] {
        fs::write(&config, format!("[workspace]\nmembers=['{pattern}']\n")).unwrap();
        assert!(fail(root, &["workspace", "list"]).contains("invalid workspace path"));
    }
    fs::create_dir(root.join("folder")).unwrap();
    fs::write(&config, "[workspace]\nmembers=['untracked/*']\n").unwrap();
    assert_eq!(run(root, &["workspace", "--json"]), "[]\n");
    fs::write(&config, "[workspace]\nmembers=['folder']\n").unwrap();
    assert!(fail(root, &["workspace", "list"]).contains("has no u.toml"));
    fs::write(
        &config,
        "[workspace]\nmembers=['packages/*','packages/example']\n",
    )
    .unwrap();
    assert!(fail(root, &["workspace", "list"]).contains("duplicate workspace member"));
    fs::write(&config, original).unwrap();
    run(root, &["new", "packages/second", "--name", "example"]);
    assert!(fail(root, &["--workspace", "sync"]).contains("duplicate workspace package"));
}

#[test]
fn only_the_nearest_workspace_within_the_editor_boundary_is_selected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--workspace"]);
    run(root, &["new", "packages/app"]);
    let app = root.join("packages/app");
    let output = cli_with_env(
        &app,
        &["workspace", "list"],
        &[],
        &[("ULANG_WORKSPACE_ROOT", &app)],
    );
    assert!(!output.ok && output.err.contains("no [workspace]"));
    run(root, &["new", "--workspace", "nested"]);
    run(root, &["new", "nested/packages/inner"]);
    let dir = root.join("nested/packages/inner/tests");
    let list = run(&dir, &["workspace", "list"]);
    assert!(list.contains("inner") && !list.contains("app"));
}

#[cfg(unix)]
#[test]
fn workspace_members_cannot_escape_via_symlinks() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    run(temp.path(), &["new", "--workspace", "suite"]);
    run(temp.path(), &["new", "outside"]);
    let root = temp.path().join("suite");
    let alias = root.join("packages/injected");
    symlink(temp.path().join("outside"), &alias).unwrap();
    assert!(fail(&root, &["workspace", "list"]).contains("symlink"));
    fs::write(
        root.join("u.toml"),
        "[workspace]\nmembers=['packages/injected']\n",
    )
    .unwrap();
    assert!(fail(&root, &["-p", "outside", "run"]).contains("symlink"));
    fs::write(
        root.join("u.toml"),
        "[workspace]\nmembers=['packages/*']\nexclude=['packages/injected']\n",
    )
    .unwrap();
    assert_eq!(run(&root, &["workspace", "list", "--json"]), "[]\n");
}

#[cfg(unix)]
#[test]
fn workspace_flags_do_not_capture_uv_options_or_script_arguments() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--workspace"]);
    run(root, &["new", "packages/app"]);
    let uv = root.join("fake uv");
    fs::write(&uv, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    fs::set_permissions(&uv, fs::Permissions::from_mode(0o700)).unwrap();
    for prefix in [&["uv"][..], &["-p", "app", "uv"]] {
        let args = [
            prefix,
            &[
                "sync",
                "--package",
                "thing",
                "--",
                "-p",
                "--workspace",
                "two words",
            ],
        ]
        .concat();
        let result = cli_with_env(root, &args, &[], &[("ULANG_UV", &uv)]);
        assert!(result.ok, "{}", result.err);
        assert_eq!(
            result.out,
            "sync\n--package\nthing\n--\n-p\n--workspace\ntwo words\n"
        );
    }
    #[cfg(feature = "python")]
    {
        let result = run(
            root,
            &[
                "-p",
                "app",
                "run",
                "-c",
                "use sys; print(sys.argv[1]); print(sys.argv[2])",
                "--",
                "--workspace",
                "-p",
            ],
        );
        assert_eq!(result, "--workspace\n-p\n");
    }
}

#[test]
fn init_recognizes_an_existing_library_and_preserves_source_and_tests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--workspace"]);
    let lib = root.join("packages/legacy-utils");
    let source = lib.join("src/lib.u");
    let test = lib.join("tests/lib.u");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::create_dir_all(test.parent().unwrap()).unwrap();
    let program = "pub fn answer() -> int { 42 }\n";
    let checks = "use legacy_utils\nassert(legacy_utils.answer() == 42)\n";
    fs::write(&source, program).unwrap();
    fs::write(&test, checks).unwrap();
    let result = cli(root, &["init", "packages/legacy-utils"]);
    assert!(
        result.ok && result.err.contains("ulang check"),
        "{}",
        result.err
    );
    assert!(!result.err.contains("ulang run"));
    assert_eq!(fs::read_to_string(&source).unwrap(), program);
    assert_eq!(fs::read_to_string(&test).unwrap(), checks);
    assert!(!lib.join("src/main.u").exists());
    assert!(!lib.join("tests/main.u").exists());
    run(root, &["-p", "legacy-utils", "test"]);
    let mixed = root.join("packages/mixed");
    fs::create_dir_all(mixed.join("src")).unwrap();
    fs::write(mixed.join("src/lib.u"), program).unwrap();
    run(root, &["init", "packages/mixed", "--bin"]);
    assert_eq!(
        fs::read_to_string(mixed.join("src/lib.u")).unwrap(),
        program
    );
    assert!(mixed.join("src/main.u").is_file());
}

#[test]
fn library_names_are_checked_before_writing_and_legacy_module_keys_still_work() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--workspace"]);
    for name in ["if", "match", "true", "return"] {
        let path = format!("packages/{name}");
        let error = fail(root, &["new", &path, "--lib"]);
        assert!(error.contains("--name"), "{error}");
        assert!(!root.join(path).exists());
    }
    run(root, &["new", "packages/assert", "--lib"]);
    run(root, &["-p", "assert", "test"]);
    run(root, &["new", "packages/app"]);
    let alias = fail(
        root,
        &["-p", "app", "add", "--path", "../assert", "--name", "if"],
    );
    assert!(alias.contains("--name"), "{alias}");
    let module = root.join("packages/if");
    fs::create_dir_all(module.join("src")).unwrap();
    fs::write(module.join("u.toml"), "[package]\nname='if'\n").unwrap();
    fs::write(module.join("src/numbers.u"), "pub let x = 42\n").unwrap();
    run(root, &["-p", "app", "add", "--path", "../if"]);
    assert_eq!(
        run(
            root,
            &["-p", "app", "run", "-c", "use numbers\nprint(numbers.x)"]
        ),
        "42\n"
    );
    let path = fail(root, &["-p", "app", "add", "--path", "packages/assert"]);
    assert!(
        path.contains("packages/assert") && path.contains("--path"),
        "{path}"
    );
    let path = fail(root, &["-p", "app", "add", "--path", "../assert/u.toml"]);
    assert!(
        path.contains("directory") && path.contains("--path"),
        "{path}"
    );
}

#[test]
fn normalized_alias_collisions_are_rejected_across_groups_and_rename_resolves_them() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    run(root, &["init", "--workspace"]);
    for name in ["math-utils", "math_utils"] {
        run(root, &["new", &format!("packages/{name}"), "--lib"]);
    }
    run(root, &["new", "packages/app"]);
    let app = root.join("packages/app");
    run(root, &["-p", "app", "add", "--path", "../math-utils"]);
    let snapshot = || ["u.toml", "u.lock"].map(|name| fs::read(app.join(name)).unwrap());
    let locked = snapshot();
    for group in [&[][..], &["--dev"]] {
        let args = [&["-p", "app", "add", "--path", "../math_utils"][..], group].concat();
        let msg = fail(root, &args);
        assert!(
            msg.contains("math_utils") && msg.contains("--rename"),
            "{msg}"
        );
        assert_eq!(snapshot(), locked);
    }
    run(
        root,
        &[
            "-p",
            "app",
            "add",
            "--path",
            "../math_utils",
            "--rename",
            "more-math",
        ],
    );
    let code = "use math_utils\nuse more_math\nprint(more_math.add(math_utils.add(10, 12), 20))";
    assert_eq!(run(root, &["-p", "app", "run", "-c", code]), "42\n");
    run(root, &["-p", "app", "remove", "--native", "more-math"]);
    assert_eq!(snapshot(), locked);
}

#[test]
fn project_commands_accept_cargo_selectors_after_the_command() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    run(root, &["init", "--workspace"]);
    run(root, &["new", "packages/app"]);
    run(root, &["new", "packages/other"]);
    let app = root.join("packages/app");
    let nested = root.join("packages/other/src");
    fs::write(app.join("src/main.u"), "print(6*7)\n").unwrap();
    assert_eq!(run(root, &["run", "-p", "app"]), "42\n");
    assert_eq!(
        run(
            &nested,
            &[
                "run",
                "--engine=auto",
                "--package=app",
                "src/main.u",
                "--no-sync"
            ]
        ),
        "42\n"
    );
    assert_eq!(run(root, &["run", "-papp", "--echo", "-c", "-42"]), "-42\n");
    let stdin = cli_with_stdin(
        root,
        &["run", "-", "--stdin-filename", "src/stdin.u", "-papp"],
        b"print(21 * 2)\n",
    );
    assert!(stdin.ok && stdin.out == "42\n", "{}", stdin.err);
    assert_eq!(
        run(root, &["check", "src", "--package", "app", "--json"]),
        "[]\n"
    );
    run(&nested, &["check", "--workspace"]);
    run(root, &["fmt", "-p", "app"]);
    assert_eq!(
        fs::read_to_string(app.join("src/main.u")).unwrap(),
        "print(6 * 7)\n"
    );
    run(root, &["fmt", "--workspace", "--check"]);
    run(root, &["test", "--workspace"]);
    fs::write(app.join("tests/main.u"), "assert(false)\n").unwrap();
    run(root, &["test", "-p", "other"]);
    let failure = fail(root, &["test", "--workspace"]);
    assert!(
        failure.contains("[app]") && !failure.contains("[other]"),
        "{failure}"
    );
    for args in [
        &["run", "--workspace"][..],
        &["test", "--workspace", "--package=app"],
        &["--workspace", "test", "-p", "app"],
        &["-p", "app", "run", "--package=other"],
        &["fmt", "-p", "app", "--manifest-path", "packages/app/u.toml"],
        &[
            "check",
            "--workspace",
            "--manifest-path=packages/other/u.toml",
        ],
        &["check", "-p", "unknown"],
    ] {
        fail(root, args);
    }
}

#[test]
fn manifest_path_selects_a_project_without_a_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    run(root, &["new", "app directory", "--name", "app"]);
    let path = "app directory/u.toml";
    let app = root.join("app directory");
    fs::write(app.join("src/main.u"), "print(6*7)\n").unwrap();
    assert_eq!(run(root, &["run", "--manifest-path", path]), "42\n");
    assert_eq!(
        run(
            root,
            &["run", "--manifest-path=app directory/u.toml", "src/main.u"]
        ),
        "42\n"
    );
    run(root, &["test", "--manifest-path", path]);
    assert_eq!(
        run(root, &["check", "--json", "--manifest-path", path]),
        "[]\n"
    );
    run(root, &["fmt", "src/main.u", "--manifest-path", path]);
    run(root, &["fmt", "--check", "--manifest-path", path]);
    assert_eq!(
        fs::read_to_string(app.join("src/main.u")).unwrap(),
        "print(6 * 7)\n"
    );
    fail(
        root,
        &["run", "--manifest-path", "missing/u.toml", "-c", "print(1)"],
    );
    assert!(!root.join("u.toml").exists());
}

#[test]
fn selectors_inside_source_and_after_double_dash_remain_data() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    run(root, &["init", "--workspace"]);
    run(root, &["new", "packages/app"]);
    let source = "print(\"--workspace --manifest-path --package other\")";
    assert_eq!(
        run(root, &["run", "-c", source, "--package", "app"]),
        "--workspace --manifest-path --package other\n"
    );
    // A token identical to a selector is the required value of -c.
    let output = cli(root, &["check", "-c", "--workspace", "-p", "app", "--json"]);
    let diagnostics: Value = serde_json::from_str(&output.out).unwrap();
    assert!(
        diagnostics[0]["path"]
            .as_str()
            .unwrap()
            .contains("<command>.u")
    );
    #[cfg(feature = "python")]
    {
        let out = run(
            root,
            &[
                "run",
                "-p",
                "app",
                "-c",
                "use sys; print(sys.argv[1]); print(sys.argv[2]); print(sys.argv[3]); print(sys.argv[4])",
                "--",
                "--workspace",
                "-p",
                "--manifest-path=other/u.toml",
                "two words",
            ],
        );
        assert_eq!(
            out,
            "--workspace\n-p\n--manifest-path=other/u.toml\ntwo words\n"
        );
    }
}

#[cfg(all(unix, feature = "python"))]
#[test]
fn ephemeral_invocations_enter_each_requested_member_only_once() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    run(root, &["init", "--workspace"]);
    run(root, &["new", "packages/app"]);
    run(root, &["new", "packages/other"]);
    let uv = root.join("test-uv");
    // Stand in for uv run --isolated. Execute only the supplied CLI after
    // the delimiter. This test has no external dependencies or downloads.
    fs::write(
        &uv,
        r#"#!/bin/sh
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--" ]; then
        shift
        exec "$@"
    fi
    shift
done
exit 1
"#,
    )
    .unwrap();
    fs::set_permissions(&uv, fs::Permissions::from_mode(0o700)).unwrap();
    let environment = [("ULANG_UV", uv.as_path())];
    let out = cli_with_env(
        root,
        &[
            "run",
            "--with",
            "example",
            "--manifest-path",
            "packages/app/u.toml",
            "--offline",
            "-c",
            "print(42)",
        ],
        &[],
        &environment,
    );
    assert!(out.ok, "{}", out.err);
    assert_eq!(out.out, "42\n");
    let out = cli_with_env(
        root,
        &["test", "--workspace", "--with=example", "--offline"],
        &[],
        &environment,
    );
    assert!(out.ok, "{}", out.err);
    assert_eq!(
        out.err.matches("1 passed, 0 failed").count(),
        2,
        "{}",
        out.err
    );
}
