//! Native packages are resolved by the compiler. The editor must follow
//! changes to the manifest and lock without running the package manager.
use super::*;
use std::path::PathBuf;

fn put(root: &Path, name: &str, text: &str) -> PathBuf {
    let file = root.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, text).unwrap();
    file
}

fn change(c: &mut Client, path: &Path) {
    c.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri":file(path),"type":2}]}),
    );
}

const USE: &str = "use my_lib\nlet answer = my_lib.total(40, 2)\n";
const LIBRARY: &str = "pub fn total(a: int, b: int) -> int { a + b }\nfn hidden() -> int { 0 }\n";
const APP: &str = "[package]\nname = 'app'\n[dependencies]\n";
const MANAGED: &str = "my-lib = { package = 'numbers', version = '1' }\n";

fn pin(root: &Path, key: char, version: &str) -> PathBuf {
    let sha = key.to_string().repeat(64);
    put(
        root,
        "u.lock",
        &format!(
            r#"version = 1
[[package]]
name = "app"
source = {{ kind = "path", path = "." }}
[package.dependencies.my-lib]
package = "numbers"
version = "1"
[[package]]
name = "numbers"
version = "{version}"
source = {{ kind = "registry", sha256 = "{sha}" }}
"#
        ),
    )
}

fn install(root: &Path, key: char, version: &str, source: &str) -> PathBuf {
    let package = root.join(".u/packages").join(key.to_string().repeat(64));
    put(
        &package,
        "u.toml",
        &format!("[package]\nname='numbers'\nversion='{version}'\n"),
    );
    put(&package, "src/lib.u", source)
}

fn check_library(client: &mut Client, uri: &str, library: &Path) {
    let definition = client.call("textDocument/definition", at(uri, 1, 22));
    assert_eq!(definition[0]["uri"], file(library), "{definition}");
    let definition = client.call("textDocument/definition", at(uri, 0, 6));
    assert_eq!(definition[0]["uri"], file(library), "{definition}");
    let hover = client.call("textDocument/hover", at(uri, 1, 22));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("total(a: int, b: int) -> int")),
        "{hover}"
    );
    let items = client.call("textDocument/completion", at(uri, 1, 20));
    assert!(labels(&items).contains(&"total"), "{items}");
    assert!(!labels(&items).contains(&"hidden"), "{items}");
    assert!(
        client.diagnostics(uri).is_empty(),
        "{:?}",
        client.diagnostics(uri)
    );
}

#[test]
fn dependency_alias_completion_and_navigation_follow_manifest_edits() {
    let temp = tempfile::tempdir().unwrap();
    // Out-of-workspace dependencies resolve to canonical file URIs. On
    // macOS the temporary directory often starts with the /var symlink.
    let root = temp.path().canonicalize().unwrap();
    let app = root.join("app");
    let main = put(&app, "src/main.u", USE);
    let config = |dir: &str| {
        put(
            &app,
            "u.toml",
            &format!("{APP}my-lib = {{ path = '../{dir}' }}\n"),
        )
    };
    config("one");
    let library = |dir: &str| {
        let root = root.join(dir);
        put(&root, "u.toml", "[package]\nname = 'numbers'\n");
        put(&root, "src/lib.u", LIBRARY)
    };
    let first = library("one");
    let second = library("two");
    let mut c = Client::start(&app, json!({}));
    let uri = c.open(&main, "use my_\n");
    let items = c.call("textDocument/completion", at(&uri, 0, 7));
    assert!(labels(&items).contains(&"my_lib"), "{items}");
    assert!(!labels(&items).contains(&"numbers"));
    c.change(&uri, "use my_lib.\n", 2);
    let items = c.call("textDocument/completion", at(&uri, 0, 11));
    assert!(labels(&items).contains(&"total"), "{items}");
    c.change(&uri, USE, 3);
    check_library(&mut c, &uri, &first);
    change(&mut c, &config("two"));
    check_library(&mut c, &uri, &second);
    c.finish();
}

#[test]
fn managed_library_follows_lock_and_install_marker_without_writes() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path();
    let main = put(app, "src/main.u", USE);
    let manifest = put(app, "u.toml", &format!("{APP}{MANAGED}"));
    let mut c = Client::start(app, json!({}));
    let uri = c.open(&main, USE);
    c.sync(&uri);
    assert!(c.diagnostics(&file(&manifest)).iter().any(|i| {
        i["message"]
            .as_str()
            .is_some_and(|s| s.contains("ulang sync"))
    }));
    assert!(!app.join("u.lock").exists() && !app.join(".u").exists());

    let lock = pin(app, 'a', "1.0.0");
    change(&mut c, &lock);
    c.sync(&uri);
    assert!(c.diagnostics(&file(&manifest)).iter().any(|i| {
        i["message"]
            .as_str()
            .is_some_and(|s| s.contains("not installed"))
    }));
    assert!(!app.join(".u").exists());

    let first = install(app, 'a', "1.0.0", LIBRARY);
    change(&mut c, &put(app, ".u/installed", "synced\n"));
    check_library(&mut c, &uri, &first);
    assert!(c.diagnostics(&file(&manifest)).is_empty());

    let second = install(app, 'b', "1.1.0", LIBRARY);
    change(&mut c, &pin(app, 'b', "1.1.0"));
    check_library(&mut c, &uri, &second);
    let matches = c.call("workspace/symbol", json!({"query":"total"}));
    assert_eq!(matches.as_array().unwrap().len(), 1, "{matches}");
    assert_eq!(matches[0]["location"]["uri"], file(&second));
    assert_eq!(
        c.call("textDocument/prepareRename", at(&uri, 1, 22)),
        Value::Null
    );
    let readonly = c.open(&second, LIBRARY);
    assert_eq!(
        c.call("textDocument/prepareRename", at(&readonly, 0, 10)),
        Value::Null
    );
    assert_eq!(
        c.call(
            "textDocument/formatting",
            json!({
                "textDocument":{"uri":readonly},"options":{"tabSize":4,"insertSpaces":true}
            })
        ),
        json!([])
    );
    assert_eq!(fs::read_to_string(&second).unwrap(), LIBRARY);
    c.finish();
}

#[test]
fn invalid_lock_withdraws_old_types_and_only_affects_its_own_project() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let main = put(&app, "src/main.u", USE);
    put(&app, "u.toml", &format!("{APP}{MANAGED}"));
    let lock = pin(&app, 'a', "1.0.0");
    let library = install(&app, 'a', "1.0.0", LIBRARY);
    let other = temp.path().join("other");
    put(&other, "u.toml", "[package]\nname='other'\n");
    let clean = put(&other, "src/main.u", "use science\n");
    let mut c = Client::start(
        temp.path(),
        json!({"workspaceTrusted":true,"pythonAutoInspect":false}),
    );
    let uri = c.open(&main, USE);
    let healthy = c.open(&clean, "use science\n");
    check_library(&mut c, &uri, &library);
    fs::write(&lock, "version = !!!\n").unwrap();
    change(&mut c, &lock);
    let def = c.call("textDocument/definition", at(&uri, 1, 22));
    assert!(def.is_null() || def == json!([]), "{def}");
    assert!(c.diagnostics(&file(&lock)).iter().any(|i| {
        i["message"]
            .as_str()
            .is_some_and(|s| s.contains("invalid u.lock") && s.contains("ulang lock"))
    }));
    let status = c.call("u/pythonStatus", json!({"uri":healthy}));
    assert_eq!(status["available"], json!(["science"]), "{status}");
    let status = c.call("u/pythonStatus", json!({"uri":uri}));
    assert_eq!(status["available"], json!([]), "{status}");
    change(&mut c, &pin(&app, 'a', "1.0.0"));
    check_library(&mut c, &uri, &library);
    assert!(c.diagnostics(&file(&lock)).is_empty());
    c.finish();
}

#[test]
fn path_dependency_uses_each_consumers_lock_in_a_single_refresh() {
    let temp = tempfile::tempdir().unwrap();
    let shared = temp.path().join("shared");
    put(
        &shared,
        "u.toml",
        &format!("[package]\nname='shared'\n[dependencies]\n{MANAGED}"),
    );
    let library = put(
        &shared,
        "src/lib.u",
        "use my_lib\npub fn result() -> int { my_lib.total(20, 22) }\n",
    );
    let first = temp.path().join("one");
    let second = temp.path().join("two");
    let app = |dir: &Path| {
        put(
            dir,
            "u.toml",
            &format!("{APP}shared = {{ path = '../shared' }}\n"),
        );
        put(dir, "src/main.u", "use shared\nlet n = shared.result()\n")
    };
    let healthy = app(&first);
    let broken = app(&second);
    let lock = pin(&first, 'c', "1.0.0");
    let config = fs::read_to_string(&lock).unwrap().replace(
        "[package.dependencies.my-lib]",
        r#"[package.dependencies.shared]
path = "../shared"
[[package]]
name = "shared"
source = { kind = "path", path = "../shared" }
[package.dependencies.my-lib]"#,
    );
    fs::write(&lock, &config).unwrap();
    install(&first, 'c', "1.0.0", LIBRARY);
    install(&second, 'c', "1.0.0", LIBRARY);
    let bad = put(&second, "u.lock", "version = 'incomplete'\n");
    let mut c = Client::start(temp.path(), json!({}));
    let left = c.open(&healthy, &fs::read_to_string(&healthy).unwrap());
    let right = c.open(&broken, &fs::read_to_string(&broken).unwrap());
    change(&mut c, &lock);
    let nav = |uri: &str| at(uri, 1, 16);
    assert_eq!(
        c.call("textDocument/definition", nav(&left))[0]["uri"],
        file(&library)
    );
    assert!(!c.diagnostics(&file(&bad)).is_empty());
    assert!(c.call("textDocument/definition", nav(&right)).is_null());
    fs::write(&bad, config).unwrap();
    change(&mut c, &bad);
    assert_eq!(
        c.call("textDocument/definition", nav(&right))[0]["uri"],
        file(&library)
    );
    assert!(c.diagnostics(&file(&bad)).is_empty());
    c.finish();
}

#[test]
fn managed_environment_watch_events_refresh_the_active_interpreter() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let source = put(&app, "src/main.u", "use science\n");
    put(&app, "u.toml", APP);
    put(&app, "pyproject.toml", "[project]\nname='sample'\n");
    let inherited = temp.path().join("other-env");
    let mut command = Command::new(env!("CARGO_BIN_EXE_u-lsp"));
    command
        .env("VIRTUAL_ENV", &inherited)
        .env_remove("ULANG_EPHEMERAL")
        .env_remove("ULANG_PYTHON_ENV");
    let mut c = Client::launch(
        &app,
        json!({"workspaceTrusted":true,"pythonAutoInspect":false}),
        json!({}),
        command,
    );
    let uri = c.open(&source, "use science\n");
    let status = |c: &mut Client| c.call("u/pythonStatus", json!({"uri":uri}));
    assert_eq!(
        status(&mut c)["interpreter"],
        json!(u_project::environment_interpreter(&inherited))
    );
    let marker = put(&app, ".venv/pyvenv.cfg", "version = 3.13.5\n");
    let env = app.canonicalize().unwrap().join(".venv");
    c.notifications.clear();
    change(&mut c, &marker);
    assert_eq!(
        status(&mut c)["interpreter"],
        json!(u_project::environment_interpreter(&env))
    );
    assert!(
        c.notifications
            .iter()
            .any(|n| n["method"] == "u/pythonStatusChanged")
    );
    c.notifications.clear();
    change(&mut c, &put(&app, ".venv/.ulang-updated", ""));
    let state = status(&mut c);
    assert!(
        c.notifications
            .iter()
            .any(|n| n["method"] == "u/pythonStatusChanged")
    );
    assert_eq!(state["pending"], json!([]));
    assert_eq!(state["loaded"], json!([]));
    assert!(!app.join(".u").exists());
    c.finish();
}
