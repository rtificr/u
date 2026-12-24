use std::fs;
use u_project::{format_source, source_files, write_edits};

#[test]
fn multiline_literals_and_comment_delimiters_survive_repeated_formatting() {
    let input = "   if true {  # }\r\n  print(\"a   \nb\")\r\nprint(\"a\r\nb\")\r\n# { kept\n}\r\n";
    let expected =
        "if true {  # }\n    print(\"a   \nb\")\n    print(\"a\r\nb\")\n    # { kept\n}\n";
    let output = format_source(input, "    ").unwrap();
    assert_eq!(output, expected);
    assert_eq!(format_source(&output, "    ").unwrap(), output);
    assert!(format_source(input, "\t").unwrap().contains("\n\tprint("));
    let source = "print(\"# x \\\" {  \r\n   y  \n  \n }\")";
    assert_eq!(format_source(source, "  ").unwrap(), format!("{source}\n"));
}

#[test]
fn ambiguous_edits_are_rejected() {
    for input in ["print(\"oops", "let a = [", "]", "if true { )"] {
        assert!(format_source(input, "    ").is_err(), "{input}");
    }
    assert!(format_source("print(1)", "#").is_err());
}

#[test]
fn staging_or_stale_input_failure_keeps_the_originals() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.u");
    let b = dir.path().join("b.u");
    let edits = vec![
        (a.clone(), "old a".into(), "new a".into()),
        (b.clone(), "old b".into(), "new b".into()),
    ];
    fs::write(&a, "old a").unwrap();
    assert!(write_edits(&edits).is_err());
    assert_eq!(fs::read_to_string(&a).unwrap(), "old a");
    fs::write(&b, "user b").unwrap();
    assert!(write_edits(&edits).is_err());
    assert_eq!(fs::read_to_string(&a).unwrap(), "old a");
    assert_eq!(fs::read_to_string(&b).unwrap(), "user b");
    fs::write(&b, "old b").unwrap();
    write_edits(&edits).unwrap();
    assert_eq!(fs::read_to_string(&a).unwrap(), "new a");
    assert_eq!(fs::read_to_string(&b).unwrap(), "new b");
    assert_eq!(source_files(dir.path(), false).unwrap(), [a, b]);
}

#[cfg(unix)]
#[test]
fn traversal_skips_symlinks_including_the_root_and_cycles() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(dir.path().join("outside.u"), "outside").unwrap();
    let source = src.join("actual.u");
    fs::write(&source, "script").unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o750)).unwrap();
    fs::write(src.join("actual.ui"), "interface").unwrap();
    symlink(dir.path(), src.join("cycle")).unwrap();
    symlink(dir.path().join("outside.u"), src.join("link.u")).unwrap();
    assert!(source_files(&src.join("cycle"), true).unwrap().is_empty());
    assert_eq!(
        source_files(&src, false).unwrap(),
        std::slice::from_ref(&source)
    );
    assert_eq!(source_files(&src, true).unwrap().len(), 2);
    write_edits(&[(source.clone(), "script".into(), "script\n".into())]).unwrap();
    assert_eq!(
        fs::metadata(&source).unwrap().permissions().mode() & 0o777,
        0o750
    );
}

#[test]
fn whitespace_is_normalized_without_changing_operator_or_literal_tokens() {
    for (input, expected) in [
        ("let x=foo(1,2)", "let x = foo(1, 2)"),
        ("fn f<T>(x:T)->T:x", "fn f<T>(x: T) -> T: x"),
        ("let x=-1+2*3", "let x = -1 + 2 * 3"),
        ("let x = &a[1]", "let x = &a[1]"),
        ("let x=obj[ : ,1 : 3, :: -1]", "let x = obj[:, 1:3, ::-1]"),
        ("let y=(a@b)**2", "let y = (a @ b) ** 2"),
        ("@lang(\"print\")", "@lang(\"print\")"),
        (
            "let names={ \"a,b\":  \"   x \"}",
            "let names = {\"a,b\": \"   x \"}",
        ),
        ("use lib.{a,b as c}", "use lib.{a, b as c}"),
        ("if x<2{print( x )}", "if x < 2 { print(x) }"),
        ("let x=1  # x=1", "let x = 1  # x=1"),
        ("let x=1  # x=1  \t\r\n", "let x = 1  # x=1  \t"),
        ("# end   ", "# end   "),
        ("print(\"#\")   ", "print(\"#\")"),
        (
            "let alias: fn(int) -> int = |n: int| n",
            "let alias: fn(int) -> int = |n: int| n",
        ),
    ] {
        let output = format_source(input, "    ").unwrap();
        assert_eq!(output, format!("{expected}\n"));
        assert_eq!(format_source(&output, "    ").unwrap(), output);
    }
}

#[test]
fn discovery_recognizes_renamed_environments_only_by_a_regular_marker_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let env = root.join("renamed-env");
    let normal = root.join("data");
    fs::create_dir(&env).unwrap();
    fs::write(env.join("pyvenv.cfg"), "version = 3.13").unwrap();
    fs::write(env.join("third_party.u"), "print(1)").unwrap();
    fs::write(env.join("third_party.ui"), "module third_party").unwrap();
    fs::create_dir_all(normal.join("pyvenv.cfg")).unwrap();
    let script = normal.join("test.u");
    fs::write(&script, "print(2)").unwrap();
    assert_eq!(source_files(root, true).unwrap(), [script]);
    assert!(source_files(&env, false).unwrap().is_empty());
}
