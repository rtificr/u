use super::*;

fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

#[test]
fn initialization_is_idempotent_and_preserves_existing_python_metadata() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let path = root.join("pyproject.toml");
    assert!(init(root, "bad\nname").is_err());
    assert!(!path.exists());
    assert!(init(root, "demo_app").unwrap());
    let file: toml::Value = fs::read_to_string(&path).unwrap().parse().unwrap();
    assert_eq!(file["project"]["name"].as_str(), Some("u-demo_app-env"));
    assert_eq!(file["tool"]["uv"]["package"].as_bool(), Some(false));
    assert_eq!(file["tool"]["ulang"]["managed"].as_bool(), Some(true));
    let custom = "# an existing Python project\n[tool.ruff]\nline-length = 90\n";
    fs::write(&path, custom).unwrap();
    assert!(!init(root, "demo").unwrap());
    assert_eq!(fs::read_to_string(path).unwrap(), custom);
}

#[test]
fn orphaned_lock_is_never_overwritten_or_adopted() {
    let tmp = tempfile::tempdir().unwrap();
    let lock = tmp.path().join("uv.lock");
    fs::write(&lock, "previous lock").unwrap();
    assert!(init(tmp.path(), "demo").is_err());
    assert_eq!(fs::read_to_string(lock).unwrap(), "previous lock");
    assert!(!tmp.path().join("pyproject.toml").exists());
}

#[test]
fn project_options_preserve_the_target_and_runtime() {
    for flag in [
        "--active",
        "--directory=..",
        "--project",
        "--script=x.py",
        "--package",
        "-p3.8",
        "--python=3.9",
    ] {
        assert!(validate_args("add", &args(&[flag])).is_err(), "{flag}");
    }
    let validated = validate_args(
        "add",
        &args(&[
            "--python",
            &version(),
            "-r",
            "my requirements.txt",
            "--group",
            "test",
            "--offline",
        ]),
    )
    .unwrap();
    assert_eq!(
        validated,
        ["-r", "my requirements.txt", "--group", "test", "--offline"]
    );
    assert_eq!(
        validate_args("add", &args(&["--", "--project"])).unwrap(),
        ["--", "--project"]
    );
    assert_eq!(
        update_args(&args(&["--offline", "torch", "numpy", "--index", "URL"])),
        args(&[
            "--offline",
            "--upgrade-package",
            "torch",
            "--upgrade-package",
            "numpy",
            "--index",
            "URL"
        ])
    );
    assert_eq!(
        update_args(&args(&["--offline"])),
        args(&["--upgrade", "--offline"])
    );
    let explicit = args(&["--upgrade-group", "test"]);
    assert_eq!(update_args(&explicit), explicit);
    assert_eq!(
        update_args(&args(&[
            "--group",
            "tools",
            "--extra=plots",
            "numpy",
            "torch"
        ])),
        args(&[
            "--group",
            "tools",
            "--extra=plots",
            "--upgrade-package",
            "numpy",
            "--upgrade-package",
            "torch"
        ])
    );
}

#[test]
fn protect_existing_environments_and_track_new_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let venv = tmp.path().canonicalize().unwrap().join(".venv");
    assert!(!check_environment(&venv).unwrap());
    let python = u_project::environment_interpreter(&venv);
    fs::create_dir_all(python.parent().unwrap()).unwrap();
    fs::write(&python, "").unwrap();
    let site = if cfg!(windows) {
        "Lib/site-packages".to_owned()
    } else {
        format!("lib/python{}/site-packages", version())
    };
    fs::create_dir_all(venv.join(site)).unwrap();
    assert!(check_environment(&venv).is_err());
    let cfg = venv.join("pyvenv.cfg");
    fs::write(&cfg, "version = 3.9.1").unwrap();
    assert!(check_environment(&venv).is_err());
    fs::write(
        &cfg,
        format!("version_info = {}.1\nimplementation = PyPy", version()),
    )
    .unwrap();
    assert!(check_environment(&venv).is_err());
    fs::write(
        &cfg,
        format!("version_info = {}.1\nimplementation = CPython", version()),
    )
    .unwrap();
    assert!(check_environment(&venv).unwrap());
    record_sync(&venv, false).unwrap();
    assert!(!owned(&venv).unwrap());
    assert!(venv.join(".ulang-updated").exists());
    record_sync(&venv, true).unwrap();
    assert!(owned(&venv).unwrap());
}

#[test]
#[cfg(unix)]
fn symlinks_do_not_redirect_environment_or_metadata_updates() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let destination = root.join("other");
    symlink(&destination, root.join("pyproject.toml")).unwrap();
    assert!(init(root, "demo").is_err());
    fs::create_dir(&destination).unwrap();
    symlink(&destination, root.join(".venv")).unwrap();
    assert!(check_environment(&root.join(".venv")).is_err());
    let cfg = root.join("external.cfg");
    fs::write(&cfg, format!("version_info = {}.1\n", version())).unwrap();
    symlink(&cfg, destination.join("pyvenv.cfg")).unwrap();
    let python = u_project::environment_interpreter(&destination);
    fs::create_dir_all(python.parent().unwrap()).unwrap();
    fs::write(python, "").unwrap();
    fs::create_dir_all(site_packages(&destination)).unwrap();
    assert!(check_environment(&destination).is_err());
    symlink(
        destination.join("absent"),
        destination.join(".ulang-updated"),
    )
    .unwrap();
    assert!(record_sync(&destination, false).is_err());
    assert!(!destination.join("absent").exists());
}

#[test]
fn removal_sync_preserves_install_controls_without_reusing_edit_selectors() {
    let input = args(&[
        "--group",
        "docs",
        "--locked",
        "-P",
        "builder",
        "package-to-remove",
        "--offline",
        "--cache-dir",
        "cache path",
        "--link-mode=copy",
        "--no-build",
        "--",
        "another-package",
    ]);
    assert_eq!(
        removal_sync_args(&input),
        [
            "--frozen",
            "--offline",
            "--cache-dir",
            "cache path",
            "--link-mode=copy",
            "--no-build"
        ]
    );
}

#[test]
fn sync_key_distinguishes_requirements_groups_and_extras() {
    let mut manifest =
        Manifest::parse(Path::new("u.toml"), "[package]\nname = \"demo\"\n").unwrap();
    let requirements = "[project]\ndependencies = ['numpy']\n";
    let key = |m: &Manifest| sync_key(m, requirements).unwrap();
    let base = key(&manifest);
    assert_ne!(
        base,
        sync_key(&manifest, "[project]\ndependencies = []\n").unwrap()
    );
    manifest.python.groups.push("cpu".to_owned());
    let group = key(&manifest);
    manifest.python.groups.clear();
    manifest.python.extras.push("cpu".to_owned());
    let extra = key(&manifest);
    assert_ne!(base, group);
    assert_ne!(base, extra);
    assert_ne!(group, extra);
}

#[test]
fn selections_have_independent_explicit_overrides() {
    let project = Manifest::parse(
        Path::new("u.toml"),
        "[package]\nname = \"demo\"\n[python]\ngroups = [\"test\"]\nextras = [\"cpu\"]\n",
    )
    .unwrap();
    let mut values = args(&["numpy", "--extra=gpu"]);
    apply_selection(&project, &mut values);
    assert_eq!(values, ["numpy", "--extra=gpu", "--group", "test"]);
    let mut values = args(&["--no-group", "test", "--", "literal"]);
    apply_selection(&project, &mut values);
    assert_eq!(
        values,
        ["--no-group", "test", "--extra", "cpu", "--", "literal"]
    );
    let mut values = args(&["--only-dev"]);
    apply_selection(&project, &mut values);
    assert_eq!(values, ["--only-dev"]);
}
