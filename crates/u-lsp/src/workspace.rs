//! File ownership, versioned overlays, dependency invalidation and diagnostics.

use crate::{
    document::{Document, canonical, file_uri_to_path, path_to_uri},
    index::Index,
    protocol,
    server::Server,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

fn source(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("u" | "ui"))
}

/// Files in the install store belong to an immutable, checksummed package.
pub(crate) fn installed(path: &Path) -> bool {
    path.ancestors()
        .any(|folder| folder.ends_with(".u/packages"))
}

fn excluded(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(
            ".git"
                | ".hg"
                | ".svn"
                | ".u"
                | ".venv"
                | "venv"
                | "__pycache__"
                | "target"
                | "node_modules"
        )
    )
}

fn folders(value: &Value) -> Vec<PathBuf> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["uri"].as_str().and_then(file_uri_to_path))
        .collect()
}

impl Server {
    pub fn initialize_folders(&mut self, p: &Value) {
        let mut roots = folders(&p["workspaceFolders"]);
        if roots.is_empty()
            && let Some(path) = p["rootUri"].as_str().and_then(file_uri_to_path)
        {
            roots.push(path);
        }
        for path in roots {
            self.add_folder(path);
        }
    }

    /// Canonical keys prevent duplicate symbols but editor-facing URIs must
    /// retain the workspace spelling (e.g. /var rather than /private/var).
    pub fn display_uri(&self, path: &Path) -> String {
        if let Some(uri) = self.path_uris.get(path) {
            return uri.clone();
        }
        let alias = self
            .roots
            .iter()
            .filter_map(|root| path.strip_prefix(root).ok().map(|suffix| (root, suffix)))
            .max_by_key(|(root, _)| root.components().count());
        if let Some((root, suffix)) = alias
            && let Some(original) = self.root_aliases.get(root)
        {
            return path_to_uri(&original.join(suffix));
        }
        path_to_uri(path)
    }

    fn add_folder(&mut self, original: PathBuf) {
        let root = canonical(&original);
        self.root_aliases.insert(root.clone(), original);
        if self.roots.contains(&root) {
            return;
        }
        self.inspections.require_folder = true;
        self.roots.push(root.clone());
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_dir() {
                    if !excluded(&entry.file_name()) {
                        stack.push(path);
                    }
                } else if kind.is_file() && source(&path) && !self.path_uris.contains_key(&path) {
                    self.read_disk(&path);
                }
            }
        }
    }

    pub fn change_folders(&mut self, event: &Value) {
        self.syntax_cache.clear();
        let removed: Vec<_> = folders(&event["removed"])
            .iter()
            .map(|p| canonical(p))
            .collect();
        self.root_aliases.retain(|path, _| !removed.contains(path));
        self.roots.retain(|r| !removed.contains(r));
        for folder in folders(&event["added"]) {
            self.add_folder(folder);
        }
        self.path_uris.retain(|path, uri| {
            if !self.open.contains(uri)
                && removed.iter().any(|root| path.starts_with(root))
                && !self.roots.iter().any(|root| path.starts_with(root))
            {
                self.documents.remove(uri);
                return false;
            }
            true
        });
        self.reset_inspections();
        self.refresh(&HashSet::new(), true);
        self.refresh_editor_features();
    }

    fn read_disk(&mut self, path: &Path) {
        if self.overlays.contains_key(path) {
            return;
        }
        let uri = self.display_uri(path);
        if let Ok(text) = fs::read_to_string(path) {
            self.path_uris.insert(path.to_owned(), uri.clone());
            if self
                .documents
                .get(&uri)
                .is_none_or(|doc| doc.text != text || doc.version.is_some())
            {
                self.documents.insert(uri, Document::new(text, None));
            }
        } else {
            self.path_uris.remove(path);
            self.documents.remove(&uri);
        }
    }

    pub fn open_document(&mut self, p: &Value) {
        let (Some(uri), Some(text)) = (p["uri"].as_str(), p["text"].as_str()) else {
            return;
        };
        let Some(path) = file_uri_to_path(uri) else {
            return;
        };
        let path = canonical(&path);
        let version = p["version"].as_i64();
        if self.open.contains(uri)
            && self
                .documents
                .get(uri)
                .is_some_and(|d| d.version >= version)
        {
            return;
        }
        if let Some(old) = self.path_uris.insert(path.clone(), uri.to_owned())
            && old != uri
        {
            self.documents.remove(&old);
            self.open.remove(&old);
            self.reports.remove(&old);
        }
        self.documents
            .insert(uri.to_owned(), Document::new(text.to_owned(), version));
        self.open.insert(uri.to_owned());
        self.overlays.insert(path.clone(), text.to_owned());
        self.refresh(&HashSet::from([path]), false);
    }

    pub fn change_document(&mut self, p: &Value) {
        let Some(uri) = p["textDocument"]["uri"]
            .as_str()
            .filter(|uri| self.open.contains(*uri))
        else {
            return;
        };
        let Some(path) = file_uri_to_path(uri) else {
            return;
        };
        let path = canonical(&path);
        let Some(doc) = self.documents.get_mut(uri) else {
            return;
        };
        if let Some(changes) = p["contentChanges"].as_array()
            && doc.apply_changes(changes, p["textDocument"]["version"].as_i64())
        {
            self.overlays.insert(path.clone(), doc.text.clone());
            self.refresh(&HashSet::from([path]), false);
        }
    }

    pub fn close_document(&mut self, p: &Value) {
        let Some(uri) = p["uri"].as_str() else { return };
        if !self.open.remove(uri) {
            return;
        }
        self.reports.remove(uri);
        let Some(path) = file_uri_to_path(uri) else {
            return;
        };
        let path = canonical(&path);
        self.overlays.remove(&path);
        self.read_disk(&path);
        if !self.roots.iter().any(|root| path.starts_with(root)) {
            self.path_uris.remove(&path);
            self.documents.remove(uri);
        }
        self.refresh(&HashSet::from([path]), false);
    }

    pub fn save_document(&mut self, p: &Value) {
        if let Some(path) = p["uri"].as_str().and_then(file_uri_to_path) {
            self.refresh(&HashSet::from([canonical(&path)]), false);
        }
    }

    pub fn watched_files(&mut self, events: &Value) {
        let mut changed = HashSet::new();
        let mut project_changed = false;
        let mut environments = HashSet::new();
        let mut python_files = HashSet::new();
        for event in events.as_array().into_iter().flatten() {
            let Some(path) = event["uri"].as_str().and_then(file_uri_to_path) else {
                continue;
            };
            let path = canonical(&path);
            if self.overlays.contains_key(&path) {
                continue;
            }
            let stamp = path.ends_with(".u/installed")
                || path.ends_with(".venv/.ulang-updated")
                || path.ends_with(".venv/pyvenv.cfg");
            let config = matches!(
                path.file_name().and_then(|s| s.to_str()),
                Some("u.toml" | "u.lock" | "pyproject.toml" | "uv.lock")
            );
            if stamp || config {
                let Some(folder) = path.ancestors().nth(if stamp { 2 } else { 1 }) else {
                    continue;
                };
                if self.roots.iter().any(|root| {
                    folder
                        .strip_prefix(root)
                        .is_ok_and(|p| !p.components().any(|part| excluded(part.as_os_str())))
                }) || self.path_uris.keys().any(|file| file.starts_with(folder))
                {
                    project_changed = true;
                    if !path.ends_with(".u/installed") && !path.ends_with("u.lock") {
                        environments.insert(folder.to_owned());
                    }
                }
                continue;
            }
            if !self.path_uris.contains_key(&path) {
                let included = self.roots.iter().any(|root| {
                    path.strip_prefix(root).is_ok_and(|relative| {
                        !relative.components().any(|c| excluded(c.as_os_str()))
                    })
                }) || self
                    .overlays
                    .keys()
                    .any(|open| open.parent() == path.parent());
                if !included {
                    continue;
                }
            }
            if path.file_name().is_some_and(|s| s == "py.typed") {
                if let Some(package) = path.parent() {
                    python_files.insert(package.to_owned());
                }
                continue;
            }
            if matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("py" | "pyi")
            ) {
                python_files.insert(path.with_extension(""));
                continue;
            }
            if !source(&path) {
                continue;
            }
            if event["type"] == 3 {
                if let Some(uri) = self.path_uris.remove(&path) {
                    self.documents.remove(&uri);
                }
            } else {
                self.read_disk(&path);
            }
            changed.insert(path);
        }
        let invalidated = self.invalidate_python(&python_files, &environments);
        if project_changed || !changed.is_empty() {
            self.refresh_graph(&changed, project_changed, invalidated);
        } else if invalidated {
            self.refresh_imports(self.open.iter().cloned().collect());
            self.publish_diagnostics();
        }
        if invalidated || project_changed {
            self.refresh_editor_features();
        }
    }

    /// Each affected root is checked once. The checker shares interface parses,
    /// imported programs and export tables across a batch of affected roots.
    fn refresh(&mut self, changed: &HashSet<PathBuf>, all: bool) {
        self.refresh_graph(changed, all, false);
    }

    fn refresh_graph(&mut self, changed: &HashSet<PathBuf>, all: bool, invalidated: bool) {
        let mut roots: Vec<_> = self
            .overlays
            .keys()
            .filter(|p| {
                if all || changed.contains(*p) {
                    return true;
                }
                let Some(doc) = self
                    .path_uris
                    .get(*p)
                    .and_then(|uri| self.documents.get(uri))
                else {
                    return false;
                };
                changed.iter().any(|file| {
                    doc.dependencies.contains(file)
                        || p.with_extension("") == file.with_extension("")
                        || doc.index().imports.iter().any(|import| {
                            // A previously missing module can appear without a
                            // corresponding edge in the old graph.
                            file.file_stem()
                                .and_then(|f| f.to_str())
                                .is_some_and(|stem| import.path.iter().any(|part| part == stem))
                        })
                })
            })
            .cloned()
            .collect();
        roots.sort();
        let affected = if invalidated {
            self.open.iter().cloned().collect()
        } else {
            roots
                .iter()
                .filter_map(|path| self.path_uris.get(path).cloned())
                .collect()
        };
        if roots.len() == 1 {
            self.update_graph(roots);
        } else if !roots.is_empty() {
            // Sharing parsed syntax is safe. Sharing resolved paths across
            // two projects with separate lockfiles can bind an import to
            // the wrong release of a common dependency.
            let mut groups = BTreeMap::<_, Vec<_>>::new();
            for root in roots {
                let project = root
                    .ancestors()
                    .skip(1)
                    .find(|p| {
                        let path = p.join("u.toml");
                        path.is_file() || self.overlays.contains_key(&path)
                    })
                    .map(Path::to_owned);
                groups.entry(project).or_default().push(root);
            }
            for inputs in groups.into_values() {
                self.update_graph(inputs);
            }
        }
        if all {
            self.forget_unused_packages();
        }
        self.refresh_imports(affected);
        self.publish_diagnostics();
    }

    /// A sync can replace package A by B without deleting A from the
    /// content store. Keep only versions reached by the current graph.
    fn forget_unused_packages(&mut self) {
        let active: HashSet<_> = self
            .open
            .iter()
            .filter_map(|uri| self.documents.get(uri))
            .flat_map(|doc| doc.dependencies.iter().cloned())
            .collect();
        let mut removed = HashSet::new();
        self.path_uris.retain(|path, uri| {
            if !self.open.contains(uri)
                && !active.contains(path)
                && (installed(path) || !self.roots.iter().any(|root| path.starts_with(root)))
            {
                self.documents.remove(uri);
                removed.insert(uri.clone());
                return false;
            }
            true
        });
        if !removed.is_empty() {
            for doc in self.documents.values_mut() {
                if doc.modules.values().any(|uri| removed.contains(uri)) {
                    doc.clear_graph();
                }
            }
        }
    }

    fn update_graph(&mut self, roots: Vec<PathBuf>) {
        for root in &roots {
            if let Some(doc) = self
                .path_uris
                .get(root)
                .and_then(|uri| self.documents.get_mut(uri))
            {
                doc.clear_graph();
            }
        }
        let mut result = self.syntax_cache.analyze_many(&roots, &self.overlays);
        let mut errors = HashMap::new();
        for issue in &result.problems {
            errors
                .entry(&issue.path)
                .or_insert_with(Vec::new)
                .push(issue.span.start);
        }
        for (path, text) in result.sources.drain() {
            let uri = self.display_uri(&path);
            self.path_uris.insert(path.clone(), uri.clone());
            let doc = self
                .documents
                .entry(uri)
                .or_insert_with(|| Document::new(text.clone(), None));
            if !self.overlays.contains_key(&path) && doc.text != text {
                *doc = Document::new(text, None);
            }
            if !doc.indexed() {
                let mut index = if let Some(program) = result.interface_programs.remove(&path) {
                    Index::from_interface(&doc.text, program)
                } else if result.parse_failures.contains(&path)
                    && let Some(program) = result.programs.get(&path)
                {
                    Index::incomplete(&doc.text, program)
                } else {
                    Index::new(&doc.text, result.programs.get(&path))
                };
                index.complete &= !result.parse_failures.contains(&path);
                doc.set_index(index);
            }
            doc.graph_checked = true;
            doc.error_offsets = errors.remove(&path).unwrap_or_default();
            doc.error_offsets.sort_unstable();
            doc.modules.clear();
            doc.interfaces.clear();
            // Replace erased function leaves in the same snapshot. The sparse
            // records are indexed by expression span, never by a binding name.
            doc.types = result
                .expr_types
                .remove(&path)
                .into_iter()
                .chain(result.callable_types.remove(&path))
                .flatten()
                .map(|(r, t)| ((r.start, r.end), t))
                .collect();
        }
        let mut edges = HashMap::<PathBuf, Vec<PathBuf>>::new();
        for (is_interface, items) in [(true, result.interfaces), (false, result.paths)] {
            for ((from, name), to) in items {
                if let Some(doc) = self
                    .path_uris
                    .get(&from)
                    .and_then(|uri| self.documents.get_mut(uri))
                {
                    let uri = self
                        .path_uris
                        .get(&to)
                        .cloned()
                        .unwrap_or_else(|| path_to_uri(&to));
                    doc.modules.insert(name.join("."), uri.clone());
                    if is_interface {
                        doc.interfaces.insert(name.join("."), uri);
                    }
                }
                edges.entry(from).or_default().push(to);
            }
        }
        for root in roots {
            let Some(uri) = self.path_uris.get(&root) else {
                continue;
            };
            let Some(doc) = self.documents.get_mut(uri) else {
                continue;
            };
            let mut pending = vec![root];
            let mut deps = HashSet::new();
            while let Some(next) = pending.pop() {
                if deps.insert(next.clone()) {
                    let sibling =
                        next.with_extension(if next.extension().is_some_and(|s| s == "ui") {
                            "u"
                        } else {
                            "ui"
                        });
                    if self.path_uris.contains_key(&sibling) {
                        pending.push(sibling);
                    }
                    pending.extend(edges.get(&next).into_iter().flatten().cloned());
                }
            }
            let problems = result
                .problems
                .iter()
                .filter(|issue| {
                    deps.contains(&issue.path)
                        || issue
                            .path
                            .file_name()
                            .is_some_and(|f| f == "u.toml" || f == "u.lock")
                })
                .cloned()
                .collect();
            self.reports.insert(uri.clone(), problems);
            doc.dependencies = deps;
        }
    }

    pub fn publish_diagnostics(&mut self) {
        let mut reports = BTreeMap::<String, Vec<Value>>::new();
        for uri in &self.open {
            reports.entry(uri.clone()).or_default();
        }
        let mut seen = HashSet::new();
        for issue in self.reports.values().flatten() {
            if !seen.insert((
                &issue.path,
                issue.span.start,
                issue.span.end,
                &issue.message,
            )) {
                continue;
            }
            let uri = self.display_uri(&issue.path);
            let range = if let Some(doc) = self.documents.get(&uri) {
                doc.range(issue.span.clone())
            } else {
                let source = fs::read_to_string(&issue.path).unwrap_or_default();
                Document::new(source, None).range(issue.span.clone())
            };
            let diagnostic =
                json!({"range":range,"severity":1,"source":"u","message":issue.message});
            reports.entry(uri).or_default().push(diagnostic);
        }
        self.published.retain(|uri, _| {
            if reports.contains_key(uri) {
                return true;
            }
            protocol::notify(
                "textDocument/publishDiagnostics",
                json!({"uri":uri,"diagnostics":[]}),
            );
            if let Some(doc) = self.documents.get_mut(uri) {
                doc.diagnostics.clear();
            }
            false
        });
        for (uri, mut problems) in reports {
            problems.extend_from_slice(self.inspected_call_reports(&uri));
            problems.sort_by_key(|v| {
                let start = &v["range"]["start"];
                (start["line"].as_u64(), start["character"].as_u64())
            });
            let version = self.documents.get(&uri).and_then(|doc| doc.version);
            if self
                .published
                .get(&uri)
                .is_some_and(|(v, old)| *v == version && *old == problems)
            {
                continue;
            }
            protocol::notify(
                "textDocument/publishDiagnostics",
                json!({"uri":uri,"version":version,"diagnostics":problems}),
            );
            if let Some(doc) = self.documents.get_mut(&uri) {
                doc.diagnostics = problems.clone();
            }
            self.published.insert(uri, (version, problems));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn unchanged_interface_is_reused_until_its_text_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path());
        let api = root.join("api.ui");
        let main = root.join("main.u");
        fs::write(&api, "module api\nfn get() -> int\n").unwrap();
        fs::write(&main, "use api\nlet number: int = api.get()\n").unwrap();
        let mut server = Server::new(mpsc::sync_channel(1).0);
        server.add_folder(root);
        server.update_graph(vec![main.clone()]);
        let first = server.syntax_cache.hits();
        fs::write(&main, "use api\nlet n: int = api.get()\n").unwrap();
        server.update_graph(vec![main.clone()]);
        assert!(server.syntax_cache.hits() > first);
        let uri = path_to_uri(&main);
        assert!(server.reports[&uri].is_empty());
        fs::write(&api, "module api\nfn get() -> str\n").unwrap();
        server.update_graph(vec![main]);
        assert!(!server.reports[&uri].is_empty());
        let interface = &server.documents[&path_to_uri(&api)];
        assert_eq!(interface.index().symbols[0].ty.as_deref(), Some("str"));
    }
}
