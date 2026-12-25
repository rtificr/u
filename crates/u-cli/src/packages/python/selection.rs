//! uv accepts unmatched package filters. Report typos only when an existing
//! lock provides a package list and the selector is a plain distribution name.
use miette::{Result, bail};
use std::{collections::HashSet, ffi::OsString, fs, path::Path};

// PEP 503 treats runs of dots, underscores and hyphens as a single hyphen.
// Leave version bounds, globs, extras and other uv syntax to uv.
fn normalized(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    if !bytes.first()?.is_ascii_alphanumeric() || !bytes.last()?.is_ascii_alphanumeric() {
        return None;
    }
    let mut key = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() {
            key.push(byte.to_ascii_lowercase() as char);
        } else if b"._-".contains(&byte) {
            if !key.ends_with('-') {
                key.push('-');
            }
        } else {
            return None;
        }
    }
    Some(key)
}

fn locked_names(root: &Path) -> Option<HashSet<String>> {
    let path = root.join("uv.lock");
    let lock = path.symlink_metadata().ok()?;
    let project = root.join("pyproject.toml").symlink_metadata().ok()?;
    // A handwritten dependency change may introduce packages on this very
    // update. Let uv resolve those and diagnose missing or incomplete locks.
    if !lock.is_file() || !project.is_file() || project.modified().ok()? > lock.modified().ok()? {
        return None;
    }
    let data: toml::Table = fs::read_to_string(path).ok()?.parse().ok()?;
    if data.get("version")?.as_integer()? != 1 {
        return None;
    }
    let packages = data.get("package")?.as_array()?;
    let mut names = HashSet::with_capacity(packages.len());
    let mut has_root = false;
    for package in packages {
        let source = package.get("source")?.as_table()?;
        has_root |= ["virtual", "editable", "directory"]
            .iter()
            .any(|key| source.get(*key).and_then(toml::Value::as_str) == Some("."));
        names.insert(normalized(package.get("name")?.as_str()?)?);
    }
    has_root.then_some(names)
}

pub(super) fn validate(root: &Path, action: &str, args: &[OsString]) -> Result<()> {
    let flag = match action {
        "tree" => "--package",
        // update --no-sync uses uv lock with the same upgrade selectors.
        "update" | "lock" => "--upgrade-package",
        _ => return Ok(()),
    };
    let mut selected = Vec::new();
    let mut iter = args.iter().take_while(|arg| *arg != "--");
    while let Some(arg) = iter.next() {
        let Some(arg) = arg.to_str() else { continue };
        let name = if arg == flag || (action != "tree" && arg == "-P") {
            iter.next().and_then(|value| value.to_str())
        } else if let Some(suffix) = arg.strip_prefix(flag) {
            suffix.strip_prefix('=')
        } else if action != "tree" {
            arg.strip_prefix("-P")
                .map(|s| s.strip_prefix('=').unwrap_or(s))
        } else {
            None
        };
        if let Some(name) = name
            && let Some(key) = normalized(name)
        {
            selected.push((name, key));
        }
    }
    if !selected.is_empty()
        && let Some(packages) = locked_names(root)
        && let Some((name, _)) = selected.iter().find(|(_, key)| !packages.contains(key))
    {
        bail!(
            "no Python package named {name:?} in uv.lock. Check the spelling with `ulang tree --python-only` or run `ulang lock` after editing dependencies."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: &str = r#"version = 1
revision = 5
requires-python = ">=3.13, <3.15"

[[package]]
name = "my-project"
version = "0.1.0"
source = { virtual = "." }
dependencies = [{ name = "data-tools" }]

[[package]]
name = "data-tools"
version = "1.0.0"
source = { registry = "file:///offline" }
dependencies = [{ name = "numpy" }]

[[package]]
name = "numpy"
version = "2.0.1"
source = { registry = "file:///offline" }
"#;

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("pyproject.toml"),
            "[project]\nname='my-project'\nversion='0.1.0'\n",
        )
        .unwrap();
        fs::write(dir.path().join("uv.lock"), LOCK).unwrap();
        dir
    }

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn validates_normalized_names_including_transitive_and_repeated_selectors() {
        let dir = project();
        let root = dir.path();
        validate(
            root,
            "tree",
            &args(&["--package", "DaTa._-TOOLS", "--package=nUmPy"]),
        )
        .unwrap();
        let positional = super::super::update_args(&args(&["NumPy", "DATA_TOOLS"]));
        validate(root, "update", &positional).unwrap();
        for (action, values) in [
            ("tree", &["--package", "numpy", "--package=typo"][..]),
            ("tree", &["--package", "typo"]),
            ("update", &["--upgrade-package=typo"]),
            ("update", &["-Ptypo"]),
            ("update", &["-P=typo"]),
            ("update", &["-P", "typo"]),
            ("lock", &["--upgrade-package", "typo"]),
        ] {
            let err = validate(root, action, &args(values))
                .unwrap_err()
                .to_string();
            assert!(err.contains("typo") && err.contains("uv.lock"), "{err}");
        }
    }

    #[test]
    fn leaves_nonliteral_requests_and_unrelated_commands_to_uv() {
        let dir = project();
        for (action, values) in [
            ("tree", &["--package=foo*"][..]),
            ("update", &["-P", "other==1", "--upgrade-package=other>=2"]),
            ("lock", &["--upgrade-group", "docs"]),
            ("update", &["--upgrade", "--", "-Ptypo"]),
            ("add", &["-Ptypo"]),
        ] {
            validate(dir.path(), action, &args(values)).unwrap();
        }
    }

    #[test]
    fn missing_incomplete_or_outdated_locks_do_not_prevent_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let project = root.join("pyproject.toml");
        fs::write(&project, "[project]\nname='my-project'\n").unwrap();
        let validate_update = || validate(root, "update", &args(&["-P", "new-package"])).unwrap();
        validate_update();
        for data in [
            "garbage",
            "version = 1",
            "version = 1\n[[package]]\nname = 'only'",
        ] {
            fs::write(root.join("uv.lock"), data).unwrap();
            validate_update();
        }
        let lock = root.join("uv.lock");
        fs::write(&lock, LOCK).unwrap();
        fs::File::options()
            .write(true)
            .open(lock)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        validate_update();
    }
}
