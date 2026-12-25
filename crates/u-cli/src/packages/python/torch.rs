//! Scope PyTorch's CPU index before uv resolves anything. An ordinary
//! `--index` would also put that mirror ahead of PyPI for unrelated names.
use super::super::files;
use miette::{IntoDiagnostic, Result, bail, miette};
use std::{collections::BTreeSet, ffi::OsString, path::Path, process::ExitCode};
use toml_edit::{ArrayOfTables, DocumentMut, InlineTable, Item, Table, value};

const INDEX: &str = "pytorch-cpu";
const URL: &str = "https://download.pytorch.org/whl/cpu";

// Only identify distribution names. uv still parses all the requirements.
// Keep source-changing options out of this shortcut. The ordinary add path
// accepts uv's other index and source options unchanged.
fn names(args: &[OsString]) -> Result<BTreeSet<String>> {
    let mut packages = BTreeSet::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        let key = text.split('=').next().unwrap_or_default();
        match key {
            "--dev" | "--offline" | "--frozen" | "--no-sync" | "--quiet" | "-q" | "--verbose"
            | "-v" | "--upgrade" | "-U" | "--refresh" | "--no-progress" | "--no-build" => {}
            "--group" | "--optional" | "--cache-dir" | "--bounds" | "--prerelease" => {
                if !text.contains('=') && iter.next().is_none() {
                    bail!("{key} requires a value");
                }
            }
            _ if key.starts_with('-') => {
                bail!("cannot combine {key} with --torch-cpu");
            }
            _ => {
                if text.contains(['@', '/', '\\']) {
                    bail!(
                        "use package names with --torch-cpu, for example 'ulang add torch --torch-cpu'"
                    );
                }
                let name = text
                    .trim()
                    .split(['[', '<', '>', '!', '~', '=', ';', ' '])
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if matches!(name.as_str(), "torch" | "torchvision" | "torchaudio") {
                    packages.insert(name);
                }
            }
        }
    }
    if packages.is_empty() {
        bail!("--torch-cpu needs torch, torchvision or torchaudio");
    }
    Ok(packages)
}

fn table<'a>(parent: &'a mut Table, key: &str) -> Result<&'a mut Table> {
    parent
        .entry(key)
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or_else(|| miette!("expected a {key} table in pyproject.toml for --torch-cpu"))
}

fn configure(text: &str, packages: BTreeSet<String>) -> Result<String> {
    let mut doc = text.parse::<DocumentMut>().into_diagnostic()?;
    let uv = table(table(doc.as_table_mut(), "tool")?, "uv")?;
    let indexes = uv
        .entry("index")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
        .as_array_of_tables_mut()
        .ok_or_else(|| miette!("--torch-cpu requires [[tool.uv.index]] tables"))?;
    let mut found = false;
    for index in indexes.iter() {
        let named = index.get("name").and_then(Item::as_str) == Some(INDEX);
        let official = index
            .get("url")
            .and_then(Item::as_str)
            .is_some_and(|url| url.trim_end_matches('/') == URL);
        if named || official {
            if found
                || !named
                || !official
                || index.get("explicit").and_then(Item::as_bool) != Some(true)
                || index.get("default").and_then(Item::as_bool) == Some(true)
            {
                bail!(
                    "conflicting PyTorch index in pyproject.toml. --torch-cpu needs one index named {INDEX} at {URL} with explicit = true"
                );
            }
            found = true;
        }
    }
    if !found {
        let mut index = Table::new();
        index["name"] = value(INDEX);
        index["url"] = value(URL);
        index["explicit"] = value(true);
        indexes.push(index);
    }
    let sources = table(uv, "sources")?;
    for name in packages {
        if let Some((_, current)) = sources
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(&name))
        {
            if !current.as_table_like().is_some_and(|source| {
                source.len() == 1 && source.get("index").and_then(Item::as_str) == Some(INDEX)
            }) {
                bail!(
                    "pyproject.toml already selects a different source for {name}. Review [tool.uv.sources] before using --torch-cpu."
                );
            }
        } else {
            let mut source = InlineTable::new();
            source.insert("index", INDEX.into());
            source.fmt();
            sources[&name] = value(source);
        }
    }
    Ok(doc.to_string())
}

pub(super) fn add(
    path: &Path,
    mut args: Vec<OsString>,
    invoke: impl FnOnce(Vec<OsString>) -> Result<ExitCode>,
) -> Result<ExitCode> {
    if super::enabled("UV_NO_SOURCES") {
        bail!("unset UV_NO_SOURCES before using --torch-cpu");
    }
    let original = files::read(path)?.ok_or_else(|| miette!("missing pyproject.toml"))?;
    let mut packages = names(&args)?;
    // uv applies project sources to direct requirements. Leaving torch
    // transitive here can pull a CUDA build alongside a CPU vision wheel.
    if packages.insert("torch".to_owned()) {
        args.push("torch".into());
    }
    let prepared = configure(&original, packages)?;
    files::replace(path, Some(&original), &prepared)?;
    let result = invoke(args);
    // uv rolls its failed add back to the prepared metadata. Only undo
    // our own edit, preserving any changes made concurrently by an editor.
    if !matches!(result, Ok(ExitCode::SUCCESS)) && files::read(path)?.as_deref() == Some(&prepared)
    {
        files::replace(path, Some(&prepared), &original)?;
    }
    result
}
