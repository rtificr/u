//! Static, offline API reference. The only execution path is an explicit
//! `doc --test`, which runs each example in a new instance of this CLI.
mod catalog;
mod examples;
mod extract;
mod links;
mod signatures;

use crate::{output, packages::files};
use clap::Args;
use miette::{IntoDiagnostic, Result, WrapErr, bail, miette};
use serde::Serialize;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Args, Default)]
#[command(after_help = "Examples
  ulang doc --std --open         Browse the bundled U documentation
  ulang doc Dict.get_option      Read one item in the terminal
  ulang doc --search predicate   Find related names and behaviors
  ulang doc --check --test       Check docs and run trusted examples
  ulang doc --path src/lib.u     Document one file without running it")]
pub struct Options {
    /// Qualified item name, or a unique short name. Add () to select a function.
    item: Option<String>,
    /// Select the bundled library. This is the default outside a U project.
    #[arg(long, conflicts_with_all = ["path", "document_private_items"])]
    std: bool,
    /// Document a specific .u or .ui file, directory or package.
    #[arg(long)]
    path: Option<PathBuf>,
    /// Include non-public declarations.
    #[arg(long, visible_alias = "private")]
    document_private_items: bool,
    /// Omit source snippets from the output.
    #[arg(long)]
    no_source: bool,
    /// Find declarations by name, type, effect or description.
    #[arg(long, short, conflicts_with_all = ["item", "open", "out_dir", "check", "test"])]
    search: Option<String>,
    /// Print the documentation model, matching items or one declaration as JSON.
    #[arg(long, conflicts_with_all = ["open", "out_dir", "check", "test"])]
    json: bool,
    /// Generate HTML and open it in the default browser.
    #[arg(long, conflicts_with_all = ["check", "test"])]
    open: bool,
    /// Output directory for index.html. Defaults to .u/doc/ or .u/doc/std/.
    #[arg(short, long, value_name = "DIR", conflicts_with_all = ["check", "test"])]
    out_dir: Option<PathBuf>,
    /// Check public summaries, links, naming contracts and fences without writing.
    #[arg(long)]
    check: bool,
    /// Execute fenced U examples in separate processes. Use only on trusted code.
    #[arg(long)]
    test: bool,
}

#[derive(Serialize)]
struct Reference {
    name: String,
    version: String,
    docs: String,
    items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    overview: Option<String>,
    // A project can link into its offline library without adding the library
    // to the project's JSON, search results, item count or test suite.
    #[serde(skip)]
    library: Option<Box<Reference>>,
}

#[derive(Serialize)]
struct Item {
    id: String,
    name: String,
    kind: &'static str,
    group: String,
    signature: String,
    summary: String,
    docs: String,
    effects: Vec<String>,
    related: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alias: Option<String>,
    source: Source,
    #[serde(skip)]
    returns: Option<String>,
}

#[derive(Serialize)]
struct Source {
    path: String,
    line: usize,
    code: String,
}

impl Item {
    fn matches(&self, query: &str) -> Option<usize> {
        let name = self.name.to_lowercase();
        let id = self.id.to_lowercase();
        let text = format!(
            "{} {} {} {} {} {} {} {}",
            id,
            self.kind,
            self.group,
            self.effects.join(" "),
            self.signature,
            self.summary,
            self.docs,
            self.alias.as_deref().unwrap_or_default()
        )
        .to_lowercase();
        query
            .split_whitespace()
            .all(|word| text.contains(word))
            .then(|| {
                if id == query || name == query {
                    0
                } else if name.starts_with(query) {
                    1
                } else if name.contains(query) {
                    2
                } else if id.contains(query) {
                    3
                } else {
                    4
                }
            })
    }
    fn location(&self) -> String {
        format!("{}:{} ({})", self.source.path, self.source.line, self.id)
    }
}

// Documentation text may come from an unfamiliar project. Leave line breaks
// and tabs intact, but never send ANSI or other control sequences to the TTY.
fn plain(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_control() && !matches!(ch, '\n' | '\t') {
                '�'
            } else {
                ch
            }
        })
        .collect()
}

impl Reference {
    fn lookup(&self, query: &str) -> Result<Option<&Item>> {
        let query = query.trim();
        let name = query.trim_end_matches("()");
        let mut candidates = Vec::new();
        for item in &self.items {
            if query != name && !matches!(item.kind, "function" | "method") {
                continue;
            }
            if item.id == name {
                return Ok(Some(item));
            }
            if item.name == name || item.id.strip_suffix(name).is_some_and(|p| p.ends_with('.')) {
                candidates.push(item);
            }
        }
        match candidates.as_slice() {
            [] => Ok(None),
            [item] => Ok(Some(*item)),
            _ => {
                bail!(
                    "ambiguous item {query:?}. Use one of {}",
                    candidates
                        .iter()
                        .map(|i| i.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
    }
    fn search(&self, query: &str) -> Result<Vec<&Item>> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            bail!("supply a nonempty search term");
        }
        let mut found: Vec<_> = self
            .items
            .iter()
            .filter_map(|i| Some((i.matches(&q)?, i)))
            .collect();
        found.sort_by_key(|(rank, item)| (*rank, item.alias.is_some(), item.id.as_str()));
        Ok(found.into_iter().map(|(_, item)| item).collect())
    }
    fn describe(&self, item: &Item) -> String {
        use std::fmt::Write;
        let mut out = format!("{}  ·  {}\n{}", item.id, item.kind, item.signature);
        if !item.effects.is_empty() {
            let _ = write!(out, "\n{}", item.effects.join(" · "));
        }
        if let Some(alias) = &item.alias {
            let _ = write!(out, "\nAlias of {alias}");
        }
        for text in [&item.summary, &item.docs] {
            if !text.is_empty() {
                let _ = write!(out, "\n\n{text}");
            }
        }
        let members = self
            .items
            .iter()
            .filter(|child| child.id.rsplit_once('.').is_some_and(|(p, _)| p == item.id))
            .map(|child| child.name.as_str())
            .collect::<Vec<_>>();
        if !members.is_empty() {
            let _ = write!(out, "\n\nMembers\n{}", members.join(", "));
        }
        if !item.related.is_empty() {
            let _ = write!(out, "\n\nSee also\n{}", item.related.join(", "));
        }
        let _ = write!(out, "\n\n{}:{}", item.source.path, item.source.line);
        plain(&out)
    }
    fn html(&self) -> Result<String> {
        // The JSON goes in a non-executing script block. Escape all markup
        // delimiters, including any embedded closing script tags.
        let data = |reference: Option<&Reference>| -> Result<String> {
            Ok(serde_json::to_string(&reference)
                .into_diagnostic()?
                .replace('&', "\\u0026")
                .replace('<', "\\u003c")
                .replace('>', "\\u003e"))
        };
        Ok(include_str!("doc/page.html")
            .replace("{{STYLE}}", include_str!("doc/style.css"))
            .replace("{{APP}}", include_str!("doc/app.js"))
            .replace("{{LIBRARY}}", &data(self.library.as_deref())?)
            .replace("{{DATA}}", &data(Some(self))?))
    }
    fn write(&self, root: &Path, std: bool, dest: Option<PathBuf>) -> Result<PathBuf> {
        let dir = if let Some(dir) = dest {
            checked_directory(&dir, true)?;
            dir
        } else {
            let mut dir = root.to_owned();
            for subdir in [".u", "doc"].into_iter().chain(std.then_some("std")) {
                dir.push(subdir);
                files::directory(&dir, true)?;
            }
            dir
        };
        let index = dir.join("index.html");
        let old = files::read(&index)?;
        if old
            .as_deref()
            .is_some_and(|s| !s.starts_with("<!doctype html>\n<!-- Generated by ulang doc -->"))
        {
            bail!(
                "refusing to replace an unrelated {}. Choose another --out-dir",
                index.display()
            );
        }
        files::replace(&index, old.as_deref(), &self.html()?)?;
        Ok(index)
    }
}

fn open_page(path: &Path, section: Option<&str>) -> Result<()> {
    let abs = fs::canonicalize(path).into_diagnostic()?;
    let mut url = url::Url::from_file_path(abs)
        .map_err(|_| miette!("cannot form a local documentation URL"))?;
    url.set_fragment(section);
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "rundll32.exe"
    } else {
        "xdg-open"
    };
    let mut cmd = Command::new(opener);
    if cfg!(windows) {
        cmd.arg("url.dll,FileProtocolHandler");
    }
    let result = cmd
        .arg(url.as_str())
        .status()
        .into_diagnostic()
        .wrap_err_with(|| format!("could not start {opener}. Open {} manually", path.display()))?;
    if !result.success() {
        bail!("{opener} could not open {}", path.display());
    }
    Ok(())
}

fn json(data: &impl Serialize) -> Result<()> {
    output::line(serde_json::to_string_pretty(data).into_diagnostic()?)
}

// Check each component before canonicalization or creating children. Checking
// just the leaf would allow an intermediate link to redirect a doc build.
fn checked_directory(path: &Path, create: bool) -> Result<()> {
    let absolute = std::path::absolute(path).into_diagnostic()?;
    for dir in absolute.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !files::directory(dir, create)? {
            bail!("missing source directory {}", dir.display());
        }
    }
    Ok(())
}

fn items_count(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

pub fn test(path: Option<PathBuf>) -> Result<()> {
    run(Options {
        path,
        test: true,
        ..Options::default()
    })
}

pub fn run(opts: Options) -> Result<()> {
    let cwd = env::current_dir().into_diagnostic()?;
    let mut catalog = catalog::load(&cwd, &opts)?;
    if !catalog.std
        && opts.path.is_none()
        && !opts.document_private_items
        && let Some(name) = &opts.item
        && catalog.reference.lookup(name)?.is_none()
    {
        catalog = catalog::standard(&cwd)?;
    }
    let mut reference = catalog.reference;
    if opts.no_source {
        for item in reference.items.iter_mut().chain(
            reference
                .library
                .iter_mut()
                .flat_map(|library| &mut library.items),
        ) {
            item.source.code.clear();
        }
    }
    let item = if let Some(query) = &opts.item {
        Some(reference.lookup(query)?.ok_or_else(|| miette!("no item {query:?}. Try `ulang doc --search {query:?}` or `ulang doc --std --search {query:?}`."))?)
    } else {
        None
    };
    if opts.check || opts.test {
        return examples::verify(
            &reference,
            item,
            &catalog.root,
            catalog.std,
            opts.check,
            opts.test,
        );
    }
    if let Some(query) = &opts.search {
        let found = reference.search(query)?;
        if opts.json {
            return json(&found);
        }
        if found.is_empty() {
            bail!("no matches for {query:?} in {}", plain(&reference.name));
        }
        for item in found {
            output::line(plain(&format!(
                "{}  {}  {}",
                item.id,
                item.effects.join(", "),
                item.summary
            )))?;
        }
        return Ok(());
    }
    if opts.json {
        return match item {
            Some(item) => json(item),
            None => json(&reference),
        };
    }
    if let Some(item) = item
        && !opts.open
        && opts.out_dir.is_none()
    {
        return output::line(reference.describe(item));
    }
    let index = reference.write(&catalog.root, catalog.std, opts.out_dir)?;
    output::line(format!(
        "Documented {} in {}",
        items_count(reference.items.len()),
        index.display()
    ))?;
    if opts.open {
        open_page(&index, item.map(|i| i.id.as_str()))?;
    }
    Ok(())
}
