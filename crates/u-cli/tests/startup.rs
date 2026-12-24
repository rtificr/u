mod common;

use common::{cli, cli_with_stdin};

#[test]
fn top_level_examples_work_from_an_empty_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let help = cli(dir, &["--help"]);
    assert!(help.ok, "{}", help.err);
    let mut steps = help
        .out
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("ulang ") || line.starts_with("cd "));

    for (args, code, expected) in [
        (&["run", "-c"][..], "print(6 * 7)", "42\n"),
        (
            &["run", "--echo", "-c"],
            "sum(i ** 2 for i in range(5))",
            "30\n",
        ),
    ] {
        let shown = format!("ulang {} '{code}'", args.join(" "));
        assert_eq!(steps.next(), Some(shown.as_str()));
        let result = cli(dir, &[args, &[code]].concat());
        assert!(result.ok, "{}", result.err);
        assert_eq!(result.out, expected);
    }
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
    assert_eq!(steps.next(), Some("ulang new my-app"));
    let new = cli(dir, &["new", "my-app"]);
    assert!(new.ok, "{}", new.err);
    assert_eq!(steps.next(), Some("cd my-app"));
    let project = dir.join("my-app");
    for command in ["check", "run", "test"] {
        let shown = format!("ulang {command}");
        assert_eq!(steps.next(), Some(shown.as_str()));
        let result = cli(&project, &[command]);
        assert!(result.ok, "{command}: {}", result.err);
    }
    assert_eq!(steps.next(), Some("ulang repl"));
    assert!(help.out.contains(":quit"));
    let repl = cli_with_stdin(&project, &["repl"], b"6 * 7\n:quit\n");
    assert!(repl.ok, "{}", repl.err);
    assert_eq!(repl.out, "42\n");
    assert_eq!(steps.next(), None, "unverified help example");
}

#[test]
fn command_help_explains_project_and_python_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    for (command, hint) in [
        ("new", "lowercase ASCII letter"),
        ("test", "tests/ in the nearest project"),
        ("python-stub", "math or torch.nn"),
        #[cfg(feature = "python")]
        ("python-info", "matching the embedded CPython version"),
    ] {
        let help = cli(tmp.path(), &[command, "--help"]);
        assert!(
            help.ok && help.out.contains(hint),
            "{command}: {}",
            help.out
        );
    }
}
