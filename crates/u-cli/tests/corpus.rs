//! Executable versions of the source and project rows in the audit register.
mod common;
use common::cli;
use serde_json::Value;
use std::{collections::HashSet, fs};

const CASES: &str = include_str!("../../../tests/language/cases.jsonl");
const PROJECTS: &str = include_str!("../../../tests/language/projects.jsonl");

fn rows(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines().map(|line| serde_json::from_str(line).unwrap())
}
#[test]
fn corpus_has_a_unique_expectation_for_every_original_case() {
    let mut seen = HashSet::new();
    for row in rows(CASES) {
        assert!(seen.insert(row["id"].as_str().unwrap().to_owned()));
        assert_eq!(
            ["stdout", "reject", "runtime"]
                .iter()
                .filter(|key| row[**key].is_string())
                .count(),
            1
        );
    }
    assert_eq!(seen.len(), 214);
    for row in rows(PROJECTS) {
        assert!(seen.insert(row["id"].as_str().unwrap().to_owned()));
        assert!(!row["steps"].as_array().unwrap().is_empty());
    }
    assert_eq!(seen.len(), 251);
}

fn programs(group: char) {
    let temp = tempfile::tempdir().unwrap();
    for row in rows(CASES) {
        let case = row["id"].as_str().unwrap();
        if !case.starts_with(group) {
            continue;
        }
        let dir = temp.path().join(case);
        fs::create_dir(&dir).unwrap();
        let source = row["source"].as_str().unwrap();
        fs::write(dir.join("main.u"), source).unwrap();
        if let Some(interface) = row["api.ui"].as_str() {
            fs::write(dir.join("api.ui"), interface).unwrap();
        }
        let check = cli(&dir, &["check", "--json", "main.u"]);
        let diagnostics: Vec<Value> = serde_json::from_str(&check.out)
            .unwrap_or_else(|_| panic!("{case}\n{}\n{}", check.out, check.err));
        if let Some(expected) = row["reject"].as_str() {
            assert!(
                !check.ok
                    && diagnostics
                        .iter()
                        .any(|d| d["message"].as_str().unwrap().contains(expected)),
                "{case} {source}\nexpected {expected}\n{diagnostics:?}"
            );
            for problem in diagnostics {
                let path = dir.join(problem["path"].as_str().unwrap());
                let actual = fs::read_to_string(&path).unwrap();
                let start = problem["start"].as_u64().unwrap() as usize;
                let end = problem["end"].as_u64().unwrap() as usize;
                assert!(
                    actual.get(start..end).is_some(),
                    "{case} invalid diagnostic on {path:?}"
                );
            }
            continue;
        }
        assert!(
            check.ok && diagnostics.is_empty(),
            "{case} {source}\n{diagnostics:?}"
        );
        if group == 'Y' && !cfg!(feature = "python") {
            continue;
        }
        let run = cli(&dir, &["run", "main.u"]);
        if let Some(expected) = row["runtime"].as_str() {
            assert!(
                !run.ok && run.err.contains(expected),
                "{case} {source}\nexpected {expected}, got {}",
                run.err
            );
        } else {
            assert!(run.ok, "{case} {source}\n{}", run.err);
            assert_eq!(
                run.out.trim_end_matches('\n'),
                row["stdout"].as_str().unwrap(),
                "{case} {source}"
            );
        }
    }
}
macro_rules! corpus {
    ($($name:ident=$letter:literal),*)=>{$(#[test] fn $name(){programs($letter);})*}
}
corpus!(
    source_limits = 'S',
    engines = 'B',
    parser = 'P',
    types = 'T',
    objects = 'O',
    enums = 'E',
    collections = 'C',
    python = 'Y',
    native = 'F'
);

fn projects(group: char) {
    for row in rows(PROJECTS) {
        let name = row["id"].as_str().unwrap();
        if !name.starts_with(group) {
            continue;
        }
        let temp = tempfile::tempdir().unwrap();
        for (file, text) in row["files"].as_object().unwrap() {
            let path = temp.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text.as_str().unwrap()).unwrap();
        }
        if name == "M17" {
            fs::write(
                temp.path().join("python.ui"),
                include_str!("../../../stdlib/python/python.ui"),
            )
            .unwrap();
        }
        let dir = if group == 'M' {
            temp.path().to_owned()
        } else {
            temp.path().join("app")
        };
        for step in row["steps"].as_array().unwrap() {
            let args: Vec<_> = step["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap())
                .collect();
            if name == "M17" && args[0] == "run" && !cfg!(feature = "python") {
                continue;
            }
            let result = cli(&dir, &args);
            if let Some(error) = step["error"].as_str() {
                assert!(
                    !result.ok && result.err.contains(error),
                    "{name} {args:?} expected {error}, got {}",
                    result.err
                );
                assert!(
                    result.out.is_empty(),
                    "{name} {args:?} executed code before a static failure"
                );
            } else {
                assert!(result.ok, "{name} {args:?} {}", result.err);
                assert_eq!(
                    result.out.trim_end_matches('\n'),
                    step["stdout"].as_str().unwrap(),
                    "{name} {args:?}"
                );
                if let Some(summary) = step["summary"].as_str() {
                    assert!(
                        result.err.contains(summary),
                        "{name} {args:?} {}",
                        result.err
                    );
                }
            }
        }
    }
}

#[test]
fn modules() {
    projects('M')
}
#[test]
fn packages() {
    projects('J')
}

#[test]
fn every_accepted_audit_source_formats_idempotently_and_preserves_tokens() {
    for row in rows(CASES) {
        if row["reject"].is_string() {
            continue;
        }
        let source = row["source"].as_str().unwrap();
        let formatted = u_project::format_source(source, "    ")
            .unwrap_or_else(|e| panic!("{} {source}: {e}", row["id"]));
        let repeated = u_project::format_source(&formatted, "    ").unwrap();
        assert_eq!(formatted, repeated, "{} {source}", row["id"]);
        let tokens = |text: &str| {
            u_syntax::lex("case.u", text)
                .unwrap()
                .into_iter()
                .map(|token| token.kind)
                .collect::<Vec<_>>()
        };
        let original = if source.ends_with('\n') {
            source.to_owned()
        } else {
            format!("{source}\n")
        };
        assert_eq!(
            tokens(&original),
            tokens(&formatted),
            "{} {source}",
            row["id"]
        );
        u_syntax::parse("formatted.u", &formatted).unwrap();
    }
}
