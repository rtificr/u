//! Rustdoc-style fenced examples. Generation, lookup and --check are static.
//! Only --test may start a U process. Never pass examples through a shell.
use super::{Item, Reference, links::Targets, plain};
use crate::output;
use miette::{IntoDiagnostic, Result, bail};
use std::{
    collections::{HashMap, HashSet},
    env,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Run,
    Ignore,
    Check,
    CompileFail,
    ShouldPanic,
}

struct Example {
    code: String,
    mode: Mode,
}

// Intra-reference links use [label](Owner.member). Ignore literal Markdown
// inside inline code and fences, and never fetch or validate external URLs.
fn links(line: &str, check: &mut impl FnMut(&str)) {
    let mut tail = line;
    while let Some(at) = tail.find(['[', '`']) {
        tail = &tail[at..];
        if let Some(rest) = tail.strip_prefix('`') {
            let Some((_, after)) = rest.split_once('`') else {
                break;
            };
            tail = after;
            continue;
        }
        tail = &tail[1..];
        let Some((_, rest)) = tail.split_once(']') else {
            break;
        };
        tail = rest;
        if let Some(name) = rest.strip_prefix('(')
            && let Some((target, after)) = name.split_once(')')
        {
            // Allow a trailing pair of call parentheses, for example [convert](str()).
            let (target, after) = if target.ends_with('(') {
                let Some((fragment, rest)) = after.split_once(')') else {
                    continue;
                };
                (&name[..target.len() + 1 + fragment.len()], rest)
            } else {
                (target, after)
            };
            let path = target.split_once('#').map_or(target, |(path, _)| path);
            if !target.is_empty()
                && path
                    .strip_suffix("()")
                    .unwrap_or(path)
                    .replace("::", ".")
                    .chars()
                    .all(|c| c == '.' || c == '_' || c == '-' || c.is_alphanumeric())
            {
                check(target);
            }
            tail = after;
        }
    }
}

fn blocks(docs: &str, mut prose: impl FnMut(&str)) -> Result<Vec<Example>> {
    let mut examples = Vec::new();
    let mut lines = docs.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        let Some(marker) = ["```", "~~~"].into_iter().find(|m| line.starts_with(m)) else {
            prose(line);
            continue;
        };
        let tick = marker.as_bytes()[0];
        let width = line.bytes().take_while(|b| *b == tick).count();
        let marker = &line[..width];
        let mut info = line[marker.len()..].split(',').map(str::trim);
        let label = info.next().unwrap_or_default();
        let is_u = matches!(label, "u" | "U" | "ulang");
        if !is_u && matches!(label.split_whitespace().next(), Some("u" | "U" | "ulang")) {
            bail!(
                "malformed U example flag {label:?}. Separate a flag with a comma, as in u,ignore"
            );
        }
        let mut code = String::new();
        loop {
            let Some(line) = lines.next() else {
                bail!("unclosed {marker} example fence");
            };
            if line.trim().len() >= width && line.trim().bytes().all(|b| b == tick) {
                break;
            }
            code.push_str(line);
            code.push('\n');
        }
        if !is_u {
            continue;
        }
        let mode = match info.next() {
            None => Mode::Run,
            Some("ignore") => Mode::Ignore,
            Some("no_run") => Mode::Check,
            Some("compile_fail") => Mode::CompileFail,
            Some("should_panic") => Mode::ShouldPanic,
            Some(flag) => {
                bail!("unknown U example flag {flag:?}");
            }
        };
        if info.next().is_some() {
            bail!("choose only one U example flag");
        }
        if code.trim().is_empty() {
            bail!("empty U example");
        }
        examples.push(Example { code, mode });
    }
    Ok(examples)
}

// Match the offline renderer’s heading fragments. A heading quoted in a
// code example is not a section. Reserve generated headings before allocating
// numbers for repeated titles.
fn anchors(item: &Item, targets: &Targets<'_>) -> HashSet<String> {
    let mut result = HashSet::new();
    if !item.source.code.is_empty() {
        result.insert("source".into());
    }
    if !item.related.is_empty() {
        result.insert("see-also".into());
    }
    if targets.has_children(item) {
        result.insert("members".into());
    }
    if !item.implementations.is_empty() {
        result.insert("implementations".into());
    }
    if !item.chained_functions.is_empty() {
        result.insert("chained-calls".into());
    }
    let _ = blocks(&item.docs, |line| {
        let title = line.trim_start_matches('#');
        if !(1..=6).contains(&(line.len() - title.len())) || !title.starts_with(char::is_whitespace)
        {
            return;
        }
        let mut base = String::new();
        let mut space = false;
        for c in title.trim().to_lowercase().chars() {
            if c == '`' || c == '*' {
                continue;
            }
            if c == '_' || c == '-' || c.is_alphanumeric() {
                if space && !base.is_empty() {
                    base.push('-');
                }
                space = false;
                base.push(c);
            } else {
                space = true;
            }
        }
        if base.is_empty() {
            base = "section".into();
        }
        let mut slug = base.clone();
        let mut n = 2;
        while result.contains(&slug) {
            slug = format!("{base}-{n}");
            n += 1;
        }
        result.insert(slug);
    });
    result
}

fn child(dir: &Path, code: &str, check: bool) -> Result<Output> {
    let mut cmd = Command::new(env::current_exe().into_diagnostic()?);
    if check {
        cmd.args(["check", "--short"]);
    } else {
        cmd.args(["run", "--no-sync"]);
    }
    let mut process = cmd
        .current_dir(dir)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .into_diagnostic()?;
    let sent = process
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(code.as_bytes());
    let output = process.wait_with_output().into_diagnostic()?;
    sent.into_diagnostic()?;
    Ok(output)
}

impl Example {
    fn test(&self, dir: &Path) -> Result<()> {
        let check = matches!(self.mode, Mode::Check | Mode::CompileFail);
        if self.mode == Mode::ShouldPanic {
            let out = child(dir, &self.code, true)?;
            if !out.status.success() {
                bail!(
                    "expected a runtime error, but type checking failed\n{}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
        let out = child(dir, &self.code, check)?;
        if matches!(self.mode, Mode::CompileFail | Mode::ShouldPanic) {
            if out.status.code() == Some(1) && !out.stderr.is_empty() {
                return Ok(());
            }
            bail!(
                "expected {} failure, got {}",
                if check { "a check" } else { "a runtime" },
                out.status
            );
        }
        if !out.status.success() {
            bail!(
                "{}\n{}{}",
                out.status,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(())
    }
}

// Match complete camel-case words. Methods such as ask(), issue() and
// total() do not promise a view, a predicate or a shallow copy.
fn prefix(name: &str, word: &str) -> bool {
    name.strip_prefix(word)
        .is_some_and(|suffix| suffix.starts_with(char::is_uppercase) || suffix.starts_with('_'))
}

fn standard_name(item: &Item) -> Option<&'static str> {
    let name = item.name.as_str();
    let ok = !name.contains('_');
    match item.kind {
        "class" if matches!(name, "int" | "float" | "bool" | "str" | "any") => None,
        "class" | "interface" | "enum" | "variant"
            if !ok || !name.starts_with(char::is_uppercase) =>
        {
            Some("use PascalCase for standard types and variants")
        }
        "method" | "function" | "field" | "variable"
            if !ok || !name.starts_with(char::is_lowercase) =>
        {
            Some("use lowerCamelCase for standard functions, methods and values")
        }
        _ => None,
    }
}

fn contracts(item: &Item, targets: &Targets<'_>) -> Vec<String> {
    let mut errors = Vec::new();
    if item.summary.is_empty() {
        errors.push("missing public summary. Add a ## comment above the declaration".into());
    }
    for link in &item.related {
        if targets.resolve(&item.id, link).is_none() {
            errors.push(format!("unresolved documentation link {link:?}"));
        }
    }
    let mut visited = HashSet::new();
    let mut current = item;
    while let Some(alias) = &current.alias {
        if !visited.insert(current.id.as_str()) {
            errors.push("cycle in @alias links".into());
            break;
        }
        let Some(next) = targets.primary(alias) else {
            break;
        };
        current = next;
    }
    if let Some(returns) = &item.returns {
        let effect = |value: &str| item.effects.iter().any(|e| e.eq_ignore_ascii_case(value));
        let predicate = ["is", "has", "can", "should"]
            .iter()
            .any(|p| prefix(&item.name, p));
        if (predicate || effect("Predicate")) && returns != "bool" {
            errors.push(format!("a predicate must return bool, found {returns}"));
        }
        let shared = prefix(&item.name, "as");
        let owned = prefix(&item.name, "to");
        if (shared || owned) && (effect("Mutates") || returns == "()") {
            errors.push(
                "a projection or conversion should return a value without mutating its receiver"
                    .into(),
            );
        }
        let view = effect("View");
        let shallow = effect("Shallow copy");
        let deep = effect("Deep copy");
        if (shared && (shallow || deep)) || (owned && (view || deep)) {
            errors.push("copy policy conflicts with the name. Use as… for a view, to… for a shallow collection copy and deepCopy for a recursive copy".into());
        }
        if (view && (shallow || deep)) || (shallow && deep) {
            errors.push("conflicting copy policies".into());
        }
    }
    errors
}

pub(super) fn verify(
    reference: &Reference,
    selection: Option<&Item>,
    root: &Path,
    std: bool,
    check: bool,
    test: bool,
) -> Result<()> {
    let targets = Targets::new(reference);
    let mut errors = Vec::new();
    let mut checked = 0;
    let mut passed = 0;
    let mut ignored = 0;
    // Do not let a local module shadow the bundled library's examples.
    let scratch = if std && test {
        Some(tempfile::tempdir().into_diagnostic()?)
    } else {
        None
    };
    let dir = scratch.as_ref().map_or(root, |tmp| tmp.path());
    let mut headings = HashMap::new();
    for item in &reference.items {
        if selection.is_some_and(|s| s.id != item.id) {
            continue;
        }
        checked += 1;
        let location = item.location();
        if check {
            if std && let Some(problem) = standard_name(item) {
                errors.push(format!("{location}: {problem}"));
            }
            for problem in contracts(item, &targets) {
                errors.push(format!("{location}: {problem}"));
            }
        }
        let mut validate = |link: &str| {
            if !check {
                return;
            }
            let (name, fragment) = link.split_once('#').unwrap_or((link, ""));
            let target = targets.markdown(&item.id, name);
            if !target.is_some_and(|t| {
                let mut parts = fragment.splitn(3, '.');
                if let (Some(kind), Some(name)) = (parts.next(), parts.next())
                    && let Some(child) = targets.member(t, kind, name)
                {
                    return parts.next().is_none_or(|section| {
                        headings
                            .entry(&child.id)
                            .or_insert_with(|| anchors(child, &targets))
                            .contains(section)
                    });
                }
                fragment.is_empty()
                    || headings
                        .entry(&t.id)
                        .or_insert_with(|| anchors(t, &targets))
                        .contains(fragment)
            }) {
                errors.push(format!(
                    "{location}: unresolved documentation link {link:?}"
                ));
            }
        };
        links(&item.summary, &mut validate);
        let examples = match blocks(&item.docs, |line| links(line, &mut validate)) {
            Ok(e) => e,
            Err(e) => {
                errors.push(format!("{location}: {e}"));
                continue;
            }
        };
        if check
            && std
            && item.returns.is_some()
            && item.alias.is_none()
            && !examples.iter().any(|e| e.mode == Mode::Run)
        {
            errors.push(format!(
                "{location}: missing executable example for a standard library function"
            ));
        }
        if !test {
            continue;
        }
        let skip = std && item.id.starts_with("python.") && !cfg!(feature = "python");
        for (i, example) in examples.into_iter().enumerate() {
            if skip || example.mode == Mode::Ignore {
                ignored += 1;
                continue;
            }
            match example.test(dir) {
                Ok(()) => passed += 1,
                Err(e) => errors.push(format!("{location}, example {}: {e}", i + 1)),
            }
        }
    }
    if check {
        output::line(format!(
            "Checked documentation for {}",
            super::items_count(checked)
        ))?;
    }
    if test {
        output::line(format!(
            "Documentation tests: {passed} passed, {ignored} ignored"
        ))?;
    }
    if !errors.is_empty() {
        bail!(
            "{} documentation error{}\n{}",
            errors.len(),
            if errors.len() == 1 { "" } else { "s" },
            plain(&errors.join("\n"))
        );
    }
    Ok(())
}
