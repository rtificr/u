//! Static, offline API reference. The only execution path is an explicit
//! `doc --test`, which runs each example in a new instance of this CLI.
mod catalog;
mod chains;
mod examples;
mod extract;
mod links;
mod signatures;

use crate::{output, packages::files};
use chains::ChainSignature;
use clap::Args;
use miette::{IntoDiagnostic, Result, WrapErr, bail, miette};
use serde::Serialize;
use std::{
    borrow::Cow,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Args, Default)]
#[command(after_help = "Examples
  ulang doc --std --open         Browse the bundled U documentation
  ulang doc Dict::getOption      Read one item in the terminal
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

#[derive(Clone, Serialize)]
struct Implementation {
    signature: String,
    methods: Vec<String>,
    #[serde(skip)]
    interface: Option<String>,
}

#[derive(Serialize)]
struct Item {
    id: String,
    name: String,
    kind: &'static str,
    group: String,
    signature: String,
    #[serde(
        rename = "constructorSignature",
        skip_serializing_if = "Option::is_none"
    )]
    constructor_signature: Option<String>,
    /// The primary call form stays in signature, even for overloaded functions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    overloads: Vec<String>,
    #[serde(rename = "qualifiedSignatures", skip_serializing_if = "Vec::is_empty")]
    qualified_signatures: Vec<String>,
    #[serde(rename = "chainSignatures", skip_serializing_if = "Vec::is_empty")]
    chain_signatures: Vec<ChainSignature>,
    #[serde(rename = "chainedFunctions", skip_serializing_if = "Vec::is_empty")]
    chained_functions: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    implementations: Vec<Implementation>,
    #[serde(rename = "alternateNames", skip_serializing_if = "Vec::is_empty")]
    alternate_names: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    inferred: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    intrinsic: bool,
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
    /// Keep stable dotted IDs in JSON and URLs. Show the spelling a reader
    /// can paste into a program, preserving the module part of the path.
    fn display_path(&self) -> Cow<'_, str> {
        if !self.qualified_signatures.is_empty()
            && let Some((owner, name)) = self.id.rsplit_once('.')
        {
            return format!("{owner}::{name}").into();
        }
        self.id.as_str().into()
    }

    fn signatures(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.signature.as_str())
            .chain(self.overloads.iter().map(String::as_str))
            .chain(self.constructor_signature.as_deref())
    }

    fn callable(&self) -> bool {
        matches!(self.kind, "function" | "method")
            || self.constructor_signature.is_some()
            || (self.kind == "variant" && self.qualified_signatures.iter().any(|s| s.contains('(')))
    }

    fn matches(&self, query: &str) -> Option<usize> {
        let name = self.name.to_lowercase();
        let id = self.id.to_lowercase();
        let prelude = (self.group == "Prelude").then(|| format!("prelude.{}", self.name));
        let mut fields = vec![
            self.id.as_str(),
            self.kind,
            &self.group,
            &self.summary,
            &self.docs,
            self.alias.as_deref().unwrap_or_default(),
        ];
        if let Some(path) = prelude.as_deref() {
            fields.push(path);
        }
        fields.extend(self.effects.iter().map(String::as_str));
        if !chains::matching(&self.chain_signatures, query).is_empty() {
            return Some(0);
        }
        for form in &self.chain_signatures {
            fields.push(&form.receiver);
            fields.push(&form.signature);
        }
        for signature in self
            .signatures()
            .chain(self.qualified_signatures.iter().map(String::as_str))
            .chain(self.implementations.iter().map(|i| i.signature.as_str()))
        {
            if signature.replace("::", ".").to_lowercase() == query {
                return Some(0);
            }
            fields.push(signature);
        }
        fields.extend(self.alternate_names.iter().map(String::as_str));
        let text = fields.join(" ").replace("::", ".").to_lowercase();
        query
            .split_whitespace()
            .all(|word| text.contains(word))
            .then(|| {
                if id == query
                    || name == query
                    || self.alternate_names.iter().any(|alias| {
                        alias.to_lowercase() == query
                            || alias
                                .rsplit('.')
                                .next()
                                .is_some_and(|short| short.to_lowercase() == query)
                    })
                {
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
        let query = query.trim().replace("::", ".");
        let name = query.trim_end_matches("()");
        let mut candidates = Vec::new();
        for item in &self.items {
            if query != name && !item.callable() {
                continue;
            }
            let spelling = if item.group == "Prelude" {
                name.strip_prefix("prelude.").unwrap_or(name)
            } else {
                name
            };
            if item.id == name
                || item.id == spelling
                || item.alternate_names.iter().any(|id| id == spelling)
            {
                return Ok(Some(item));
            }
            if item.name == name
                || std::iter::once(&item.id)
                    .chain(&item.alternate_names)
                    .any(|id| id.strip_suffix(name).is_some_and(|p| p.ends_with('.')))
            {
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
                        .map(|i| i.display_path())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
    }
    fn search(&self, query: &str) -> Result<Vec<&Item>> {
        let query = query.trim();
        let q = query.replace("::", ".").to_lowercase();
        if q.is_empty() {
            bail!("supply a nonempty search term");
        }
        // Use the same resolution as a direct lookup. Keep int() distinct
        // from int and never strip parentheses inside a pasted signature.
        let name = q.strip_suffix("()").filter(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_'))
        });
        let exact = self.lookup(query).ok().flatten().map(|i| i.id.as_str());
        let mut found: Vec<_> = self
            .items
            .iter()
            .filter(|item| name.is_none() || item.callable())
            .filter_map(|item| {
                let rank = if exact == Some(item.id.as_str()) {
                    0
                } else {
                    1 + item.matches(name.unwrap_or(&q))?
                };
                Some((rank, item))
            })
            .collect();
        found.sort_by_key(|(rank, item)| (*rank, item.alias.is_some(), item.id.as_str()));
        Ok(found.into_iter().map(|(_, item)| item).collect())
    }
    fn describe(&self, item: &Item) -> String {
        use std::fmt::Write;
        let mut out = format!("{}  ·  {}", item.display_path(), item.kind);
        for signature in item.signatures() {
            let _ = write!(out, "\n{signature}");
        }
        for signature in &item.qualified_signatures {
            let _ = write!(out, "\n{signature}");
        }
        if !item.effects.is_empty() {
            let _ = write!(out, "\n{}", item.effects.join(" · "));
            if item
                .qualified_signatures
                .iter()
                .any(|s| s.contains("(self: "))
            {
                let effect = |name: &str| item.effects.iter().any(|e| e.eq_ignore_ascii_case(name));
                if effect("Mutates") {
                    out.push_str("\nPass &value as self to change the original.");
                } else if effect("View") {
                    out.push_str("\nPass &value as self for a view of the original.");
                }
            }
        }
        if let Some(alias) = &item.alias {
            let _ = write!(out, "\nAlias of {alias}");
        }
        for text in [&item.summary, &item.docs] {
            if !text.is_empty() {
                let _ = write!(out, "\n\n{text}");
            }
        }
        let mut members = self
            .items
            .iter()
            .filter(|child| child.id.rsplit_once('.').is_some_and(|(p, _)| p == item.id))
            .peekable();
        if members.peek().is_some() {
            out.push_str("\n\nMembers");
            for child in members {
                for signature in child.signatures() {
                    let _ = write!(out, "\n  {signature}");
                }
                if child.kind == "variant" {
                    for signature in &child.qualified_signatures {
                        let _ = write!(out, "\n    {signature}");
                    }
                }
            }
        }
        if !item.implementations.is_empty() {
            out.push_str("\n\nImplementations");
            for implementation in &item.implementations {
                let _ = write!(out, "\n  {}", implementation.signature);
            }
        }
        let mut chains = item
            .chain_signatures
            .iter()
            .chain(
                item.chained_functions
                    .iter()
                    .filter_map(|id| self.items.iter().find(|other| other.id == *id))
                    .flat_map(|other| &other.chain_signatures),
            )
            .peekable();
        if chains.peek().is_some() {
            out.push_str("\n\nChained calls");
            for form in chains {
                let _ = write!(out, "\n  {}\n    {}", form.receiver, form.signature);
            }
        }
        if !item.related.is_empty() {
            let related = item
                .related
                .iter()
                .map(|id| {
                    self.items
                        .iter()
                        .find(|other| other.id == *id)
                        .map(Item::display_path)
                        .unwrap_or_else(|| id.as_str().into())
                })
                .collect::<Vec<_>>();
            let _ = write!(out, "\n\nSee also\n{}", related.join(", "));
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
            let mut line = format!(
                "{}  {}  {}",
                item.display_path(),
                item.effects.join(", "),
                item.summary
            );
            let mut add = |signature: &str| {
                line.push_str("\n  ");
                line.push_str(signature);
            };
            let chains = chains::matching(&item.chain_signatures, query);
            if !chains.is_empty() {
                for form in chains {
                    add(&form.receiver);
                    add(&form.signature);
                }
            } else if query.contains("::") && !item.qualified_signatures.is_empty() {
                for signature in &item.qualified_signatures {
                    add(signature);
                }
            } else {
                item.signatures().for_each(add);
            }
            output::line(plain(&line))?;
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
