mod common;

use common::{cli, cli_with_env, cli_with_stdin};
use serde_json::Value;
use std::fs;

#[test]
fn inline_and_piped_programs_use_normal_analysis_and_policy_without_creating_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = "print(6 * 7)";
    for result in [
        cli(dir, &["run", "-c", src]),
        cli_with_stdin(
            dir,
            &["run", "--engine", "interpreter", "-"],
            src.as_bytes(),
        ),
    ] {
        assert!(result.ok, "{}", result.err);
        assert_eq!(result.out, "42\n");
    }
    let checks = cli(dir, &["check", "--code", src, "--json"]);
    assert!(checks.ok && checks.out.trim() == "[]", "{}", checks.err);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);

    fs::write(dir.join("probe.py"), "open('executed', 'w').close()\n").unwrap();
    let blocked = "use probe\nprint(42)\nextern c \"unreviewed\" { fn test() -> int }\n";
    assert!(cli(dir, &["check", "-c", blocked]).ok);
    let run = cli_with_stdin(dir, &["run", "-"], blocked.as_bytes());
    assert!(
        !run.ok && run.err.contains("allow-unsafe-ffi") && run.out.is_empty(),
        "{}",
        run.err
    );
    assert!(!dir.join("executed").exists());
}

#[test]
fn generator_imports_open_on_first_pull_but_policy_is_checked_before_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("source.u"),
        "print(\"loaded\")\npub let values = [4, 5]\n",
    )
    .unwrap();
    fs::write(
        dir.join("rows.u"),
        "pub fn* data() -> Iterator<int> { use source; yield from source.values }\n",
    )
    .unwrap();
    fs::write(
        dir.join("rows.ui"),
        "module rows\nfn data() -> Iterator<int>\n",
    )
    .unwrap();
    let script = "use rows.data\nlet cursor = data()\nprint(\"ready\")\ncollect(cursor)";
    for engine in ["auto", "interpreter"] {
        let run = cli(dir, &["run", "--engine", engine, "--echo", "-c", script]);
        assert!(run.ok, "{engine}: {}", run.err);
        assert_eq!(run.out, "ready\nloaded\n[4, 5]\n");
    }
    let blocked = r#"
print("before")
fn* hidden() -> Iterator<int> {
    extern c "unreviewed" { fn test() -> int }
    yield test()
}
"#;
    let check = cli(dir, &["check", "-c", blocked]);
    assert!(check.ok, "{}", check.err);
    let run = cli(dir, &["run", "-c", blocked]);
    assert!(
        !run.ok && run.out.is_empty() && run.err.contains("allow-unsafe-ffi"),
        "{}",
        run.err
    );
}

#[test]
fn stdin_filename_selects_the_import_directory_and_overlays_in_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("sub dir")).unwrap();
    fs::write(dir.join("sub dir/lib.u"), "pub let answer = 42\n").unwrap();
    let script = "sub dir/entry.u";
    let input = b"use lib\nprint(lib.answer)\n";
    let args = ["run", "-", "--stdin-filename", script];
    let first = cli_with_stdin(dir, &args, input);
    assert!(first.ok && first.out == "42\n", "{}", first.err);
    assert!(!dir.join(script).exists());
    fs::write(dir.join(script), "unchanged").unwrap();
    let second = cli_with_stdin(dir, &args, input);
    assert!(second.ok && second.out == "42\n", "{}", second.err);
    assert_eq!(fs::read_to_string(dir.join(script)).unwrap(), "unchanged");
    let check = cli_with_stdin(
        dir,
        &["check", "--stdin-filename", "lib.ui", "-"],
        b"module lib\nlet answer: int\n",
    );
    assert!(check.ok, "{}", check.err);
    assert!(!dir.join("lib.ui").exists());
}

#[test]
fn mixed_sources_invalid_filenames_and_non_utf8_are_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for args in [
        &["run", "--stdin-filename", "x.u"][..],
        &["check", "x.u", "-c", "print(0)"],
        &["run", "-c", "print(0)", "-"],
        &["check", "-", "--json", "--short"],
        &["run", "-", "--stdin-filename", "x.ui"],
        &["check", "-", "--stdin-filename", "x.py"],
        &["check", "-", "--stdin-filename", "missing/x.u"],
    ] {
        let result = cli(dir, args);
        assert!(!result.ok && !result.err.is_empty(), "{args:?}");
    }
    let result = cli_with_stdin(dir, &["check", "-", "--json"], &[0xff]);
    assert!(!result.ok);
    let errors: Vec<Value> = serde_json::from_str(&result.out).unwrap();
    assert!(errors[0]["message"].as_str().unwrap().contains("UTF-8"));
}

#[test]
fn short_diagnostics_use_one_based_utf16_positions_and_json_uses_byte_offsets() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let input = "# check\r\nprint(\"🌱\"); let n: int = \"wrong\"\r\n";
    let check = |mode| {
        cli_with_stdin(
            dir,
            &["check", "-", "--stdin-filename", "an example.u", mode],
            input.as_bytes(),
        )
    };
    let json = check("--json");
    let concise = check("--short");
    assert!(!json.ok && !concise.ok && concise.out.is_empty());
    let errors: Vec<Value> = serde_json::from_str(&json.out).unwrap();
    let location = &errors[0];
    let offset = location["start"].as_u64().unwrap() as usize;
    let line = input[..offset].rsplit_once('\n').unwrap().1;
    assert!(line.contains('🌱'), "{location}");
    let prefix = format!(
        "{}:2:{}: error: ",
        location["path"].as_str().unwrap(),
        line.encode_utf16().count() + 1
    );
    assert!(concise.err.starts_with(&prefix), "{}", concise.err);
    assert_eq!(concise.err.lines().count(), errors.len());
    let missing = cli(dir, &["check", "--short", "missing.u"]);
    assert!(!missing.ok && missing.err.contains("missing.u:1:1: error: "));
    assert_eq!(missing.err.matches("missing.u").count(), 1);
}

#[test]
fn formatting_can_be_used_as_a_filter_or_a_dry_check() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = b"    print(42)  ";
    let formatted = cli_with_stdin(dir, &["fmt", "-"], src);
    assert!(
        formatted.ok && formatted.out == "print(42)\n",
        "{}",
        formatted.err
    );
    let args = ["fmt", "--check", "-"];
    let result = cli_with_stdin(dir, &args, src);
    assert!(!result.ok && result.out.is_empty() && result.err.contains("would format"));
    let clean = cli_with_stdin(dir, &args, formatted.out.as_bytes());
    assert!(clean.ok && clean.out.is_empty() && clean.err.is_empty());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
}

#[test]
fn editor_environment_search_stays_in_the_selected_folder() {
    use std::path::Path;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let workspace = dir.join("project space");
    let src = workspace.join("src");
    fs::create_dir_all(&src).unwrap();
    let file = src.join("main.u");
    fs::write(&file, "print(42)").unwrap();
    let marker = |base: &Path| {
        let env = base.join(".venv");
        fs::create_dir(&env).unwrap();
        fs::write(env.join("pyvenv.cfg"), "version = 0.0").unwrap();
        env
    };
    let inspect = |extra: &[(&str, &Path)]| {
        let info = cli_with_env(
            &dir,
            &["info", "--json", file.to_str().unwrap()],
            &[],
            extra,
        );
        assert!(info.ok, "{}", info.err);
        serde_json::from_str::<Value>(&info.out).unwrap()["python"].clone()
    };
    let parent = marker(&dir);
    let bound = ("ULANG_WORKSPACE_ROOT", workspace.as_path());
    assert_eq!(
        inspect(&[])["environment"],
        parent.to_string_lossy().as_ref()
    );
    let none = inspect(&[bound]);
    assert!(none["environment"].is_null());
    assert_eq!(
        none["interpreter"],
        if cfg!(windows) { "python" } else { "python3" }
    );
    let local = marker(&workspace);
    assert_eq!(
        inspect(&[bound])["environment"],
        local.to_string_lossy().as_ref()
    );
    let nearest = marker(&src);
    assert_eq!(
        inspect(&[bound])["environment"],
        nearest.to_string_lossy().as_ref()
    );
    assert_eq!(
        inspect(&[bound, ("VIRTUAL_ENV", &parent)])["environment"],
        parent.to_string_lossy().as_ref()
    );
    let missing = workspace.join("missing");
    assert!(inspect(&[("ULANG_WORKSPACE_ROOT", &missing)])["environment"].is_null());
}

#[test]
fn editor_static_interface_generation_uses_the_bounded_interpreter_search() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let parent = tmp.path().join(".venv");
    fs::create_dir(&parent).unwrap();
    fs::write(parent.join("pyvenv.cfg"), "version = 0.0").unwrap();
    fs::write(root.join("scores.pyi"), "def total(v: int) -> int: ...\n").unwrap();
    let args = ["python-stub", "scores", "--static"];
    let shell = cli(&root, &args);
    assert!(!shell.ok && shell.err.contains(".venv"), "{}", shell.err);
    let editor = cli_with_env(
        &root,
        &args,
        &[],
        &[("ULANG_WORKSPACE_ROOT", root.as_path())],
    );
    assert!(
        editor.ok && editor.out.contains("fn total(v: int) -> int"),
        "{} {}",
        editor.out,
        editor.err
    );
}

#[cfg(feature = "python")]
#[test]
fn editor_execution_and_repl_skip_a_parent_virtual_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let parent = tmp.path().join(".venv");
    fs::create_dir(&parent).unwrap();
    fs::write(parent.join("pyvenv.cfg"), "version = 0.0").unwrap();
    let source = b"use math\nprint(math.isqrt(49))\n";
    fs::write(root.join("main.u"), source).unwrap();
    let boundary = [("ULANG_WORKSPACE_ROOT", root.as_path())];
    for (args, input) in [
        (&["run", "main.u"][..], &[][..]),
        (&["test", "main.u"][..], &[][..]),
        (&["run", "--stdin-filename", "main.u", "-"][..], &source[..]),
        (&["repl"][..], &source[..]),
    ] {
        let result = cli_with_env(&root, args, input, &boundary);
        assert!(
            result.ok && result.out.contains('7'),
            "{args:?} {} {}",
            result.out,
            result.err
        );
    }
    let explicit = cli_with_env(
        &root,
        &["run", "main.u", "--python-env", "../.venv"],
        &[],
        &boundary,
    );
    assert!(
        !explicit.ok && explicit.err.contains("compatible Python"),
        "{}",
        explicit.err
    );
}

#[test]
fn info_reports_project_and_environment_without_starting_python() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let standalone = cli(dir, &["info"]);
    assert!(standalone.ok && standalone.out.contains("standalone"));
    assert!(cli(dir, &["new", "app"]).ok);
    assert!(cli(dir, &["new", "dep"]).ok);
    fs::write(
        dir.join("app/u.toml"),
        "[package]\nname='app'\n[dependencies]\nother={path='../dep'}\n",
    )
    .unwrap();
    let venv = dir.join("app/.venv");
    fs::create_dir(&venv).unwrap();
    fs::write(venv.join("pyvenv.cfg"), "version = 0.0").unwrap();
    let exe = u_project::environment_interpreter(&venv);
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, "#!/bin/sh\ntouch executed\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let result = cli(dir, &["info", "--json", "app/src/main.u"]);
    assert!(result.ok, "{}", result.err);
    let info: Value = serde_json::from_str(&result.out).unwrap();
    assert_eq!(info["project"]["name"], "app");
    assert_eq!(info["project"]["entryExists"], true);
    assert_eq!(
        info["project"]["dependencies"]["other"],
        dir.join("dep/src")
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(info["python"]["embedded"], cfg!(feature = "python"));
    assert_eq!(
        info["python"]["interpreter"],
        exe.canonicalize().unwrap().to_string_lossy().as_ref()
    );
    assert!(!dir.join("executed").exists());
    fs::write(dir.join("app/u.toml"), "invalid").unwrap();
    let bad = cli(dir, &["info", "--json", "app"]);
    assert!(!bad.ok && bad.err.is_empty());
    let err: Value = serde_json::from_str(&bad.out).unwrap();
    assert!(err["error"].as_str().unwrap().contains("u.toml"));
}

#[cfg(feature = "python")]
#[test]
fn python_arguments_identify_inline_and_stdin_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let code = "use sys\nprint(sys.argv[0])\nprint(sys.argv[1])\n";
    let inline = cli(tmp.path(), &["run", "-c", code, "--", "--example"]);
    assert!(
        inline.ok && inline.out == "-c\n--example\n",
        "{} {}",
        inline.out,
        inline.err
    );
    let pipe = cli_with_stdin(
        tmp.path(),
        &["run", "-", "--stdin-filename", "buf.u", "--", "two words"],
        code.as_bytes(),
    );
    assert!(
        pipe.ok && pipe.out == "-\ntwo words\n",
        "{} {}",
        pipe.out,
        pipe.err
    );
}

#[test]
fn unsaved_source_selects_its_project_and_prevents_disallowed_native_imports() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert!(cli(dir, &["new", "app"]).ok);
    let lib = dir.join("app/src/lib.u");
    fs::write(&lib, "pub let value = 42\n").unwrap();
    let args = ["run", "-", "--stdin-filename", "app/tests/scratch.u"];
    let src = b"use lib\nprint(lib.value)\n";
    let script = cli_with_stdin(dir, &args, src);
    assert!(script.ok && script.out == "42\n", "{}", script.err);
    let inline = cli(
        &dir.join("app"),
        &["run", "-c", "use lib\nprint(lib.value)"],
    );
    assert!(inline.ok && inline.out == "42\n", "{}", inline.err);
    fs::write(
        &lib,
        "pub let value = 42\nextern c \"unreviewed\" { fn test() -> int }\n",
    )
    .unwrap();
    let blocked = cli_with_stdin(dir, &args, src);
    assert!(
        !blocked.ok && blocked.out.is_empty() && blocked.err.contains("allow-unsafe-ffi"),
        "{}",
        blocked.err
    );
    assert!(!dir.join("app/tests/scratch.u").exists());
}

#[cfg(unix)]
#[test]
fn streams_never_follow_file_links_or_collide_with_reserved_entries() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("original.u"), "print(0)").unwrap();
    symlink("original.u", dir.join("link.u")).unwrap();
    symlink("original.u", dir.join("<stdin>.u")).unwrap();
    fs::write(dir.join("<command>.u"), "print(1)").unwrap();
    for args in [
        &["run", "-"][..],
        &["check", "-", "--stdin-filename", "link.u"],
        &["run", "-c", "print(42)"],
    ] {
        let result = cli_with_stdin(dir, args, b"print(42)");
        assert!(
            !result.ok && result.out.is_empty() && result.err.contains("cannot use"),
            "{args:?}\n{}",
            result.err
        );
    }
    assert_eq!(
        fs::read_to_string(dir.join("original.u")).unwrap(),
        "print(0)"
    );
}

#[test]
fn echo_is_opt_in_and_uses_repl_result_rules_after_successful_preflight() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    assert!(cli(dir, &["run", "-c", "6*7"]).out.is_empty());
    for (code, expected) in [
        ("", ""),
        ("# no code", ""),
        ("let x=4", ""),
        ("let x=4; x=5", ""),
        ("let x=4; x+=1", ""),
        ("let x=4; x++", ""),
        ("()", ""),
        ("print(42)", "42\n"),
        ("print(1); 41+1", "1\n42\n"),
        ("let x=6; x*7; # quiet\n", ""),
        ("let x=6; x*7 # comment ;\n", "42\n"),
        ("\"first;second;\"", "first;second;\n"),
        ("[n*n for n in range(3)]", "[0, 1, 4]\n"),
        ("let i=1; 0 <= i++ < 3", "true\n"),
    ] {
        for engine in ["auto", "interpreter"] {
            let result = cli(dir, &["run", "--engine", engine, "--echo", "-c", code]);
            assert!(result.ok, "{engine} {code}\n{}", result.err);
            assert_eq!(result.out, expected, "{engine} {code}");
        }
    }
    for engine in ["auto", "interpreter", "bytecode"] {
        let output = cli(
            dir,
            &[
                "run",
                "--engine",
                engine,
                "--echo",
                "-c",
                "let i=5; i*8 + 2",
            ],
        );
        assert!(output.ok, "{}", output.err);
        assert_eq!(output.out, "42\n");
    }
    fs::create_dir(dir.join("my scripts")).unwrap();
    fs::write(dir.join("my scripts/file.u"), "print(100)\n").unwrap();
    fs::write(dir.join("my scripts/sibling.u"), "pub let n=40\n").unwrap();
    let args = [
        "run",
        "--echo",
        "--stdin-filename",
        "my scripts/file.u",
        "-",
    ];
    let ok = cli_with_stdin(dir, &args, b"\n\nuse sibling\nsibling.n + 2\n");
    assert!(ok.ok, "{}", ok.err);
    assert_eq!(ok.out, "42\n");
    let bad = cli_with_stdin(dir, &args, b"\n\nprint(99)\nlet broken: int = true\n");
    assert!(
        !bad.ok && bad.out.is_empty() && bad.err.contains("file.u:4:"),
        "{}",
        bad.err
    );
    assert_eq!(
        fs::read_to_string(dir.join("my scripts/file.u")).unwrap(),
        "print(100)\n"
    );
    let file = cli(dir, &["run", "--echo", "my scripts/file.u"]);
    assert_eq!(file.out, "100\n");
    assert!(file.ok);
}

#[cfg(feature = "python")]
#[test]
fn echo_keeps_the_python_host_alive_until_after_rendering() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let result = cli(
        dir,
        &[
            "run",
            "--echo",
            "-c",
            "use datetime; datetime.date(2026, 12, 19)",
        ],
    );
    assert!(result.ok, "{}", result.err);
    assert_eq!(result.out, "datetime.date(2026, 12, 19)\n");
    let failed = cli(
        dir,
        &["run", "--echo", "-c", "use builtins; builtins.int(\"bad\")"],
    );
    assert!(!failed.ok && failed.out.is_empty() && failed.err.contains("ValueError"));
}

#[test]
fn callback_parameter_cells_enforce_their_contextual_type() {
    let tmp = tempfile::tempdir().unwrap();
    let source = r#"fn apply<T,U>(f:fn(T)->U, x:T)->U: f(x)
fn factory(bias:int)->fn(int)->int { |x| x+bias }
fn read(f:fn(float)->float=|x|x/2)->float: f(7)
let score:fn(float)->float=|x| { let y:any=7; x=y; x/2 }
print(apply(|x| x*2,21), factory(3)(4), read(), score(9))
print(sorted(["ccc","a","bb"],key:|s|len(s)))
let open:fn(int)->int=|n:any|{let v:any="test"; n=v; len(n)}
print(open(0))"#;
    for engine in ["auto", "interpreter"] {
        let execution = cli(tmp.path(), &["run", "--engine", engine, "-c", source]);
        assert!(execution.ok, "{}", execution.err);
        assert_eq!(execution.out, "42 7 3.5 3.5\n[a, bb, ccc]\n4\n");
        for code in [
            r#"let f:fn(int)->int=|n| {let other:any="bad"; n=other; 42}; f(2)"#,
            r#"let f:fn([int])->int=|xs| {let other:any="bad"; xs[0]=other; 42}; f([2])"#,
            r#"sorted([1,2],key: |n| {let other:any="bad"; n=other; 42})"#,
        ] {
            let err = cli(tmp.path(), &["run", "--engine", engine, "-c", code]);
            assert!(
                !err.ok && err.err.contains("expected int, found str"),
                "{}\n{code}",
                err.err
            );
        }
    }
}
