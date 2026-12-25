//! Environment-scoped metadata and a small cancellable inspection queue.
//! Automatic inspection is opt-in and only follows imports in open buffers.
//! A failed import remains cached until explicit refresh, environment changes
//! or a relevant source change. The request thread never waits on a subprocess.

use crate::{
    analysis::TokenKind,
    document::{canonical, file_uri_to_path},
    protocol,
    python_inspect::{self, Inspection, Key},
    server::{Event, Server},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::TrySendError,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const MAX_WORKERS: usize = 2;
const MAX_WAITING: usize = 64;

pub struct Completed {
    key: Key,
    cancel: Arc<AtomicBool>,
    result: Result<Inspection, String>,
}

struct Worker {
    cancel: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

struct Pending {
    request: Value,
    waiting: BTreeSet<Key>,
    // Blank refreshes may discover referenced submodules as parent results
    // arrive. Names typed after the command started are never authorized.
    snapshots: HashMap<String, u64>,
    seen: BTreeSet<Key>,
    inspected: Vec<String>,
    errors: Vec<String>,
}

impl Pending {
    fn reply(mut self) {
        self.inspected.sort();
        self.errors.sort();
        protocol::reply(
            &self.request,
            json!({"inspected":self.inspected,"errors":self.errors}),
        );
    }
}

/// Only direct source imports have a cursor site. A single key may have
/// multiple sites, or none when it names a discovered package attribute.
#[derive(Default, PartialEq)]
struct DocumentImports {
    keys: BTreeSet<Key>,
    sites: Vec<(String, u_syntax::Span)>,
}

#[derive(Default)]
pub struct Inspections {
    trusted: bool,
    execution_disabled: bool,
    automatic: bool,
    pub require_folder: bool,
    interpreter: Option<PathBuf>,
    timeout: Option<Duration>,
    workers: HashMap<Key, Worker>,
    stopping: Arc<AtomicBool>,
    queue: VecDeque<Key>,
    automatic_jobs: HashSet<Key>,
    live_jobs: HashSet<Key>,
    commands: Vec<Pending>,
    failures: HashSet<Key>,
    loaded: HashMap<Key, String>,
    declarations: HashSet<Key>,
    // Preserve links to a virtual listing over a source edit, including when
    // the edit introduces a temporary import error.
    virtual_uris: HashMap<Key, String>,
    sources: HashMap<Key, HashSet<PathBuf>>,
    environments: HashMap<String, (PathBuf, PathBuf)>,
    sequence: u64,
    imports: HashMap<String, DocumentImports>,
    call_reports: HashMap<String, Vec<Value>>,
}

impl Drop for Inspections {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        self.cancel_all();
        for (_, job) in self.workers.drain() {
            let _ = job.handle.join();
        }
    }
}

impl Inspections {
    pub fn configure(&mut self, settings: &Value, initializing: bool) {
        if initializing || settings["workspaceTrusted"] == false {
            self.trusted = settings["workspaceTrusted"] == true;
        }
        // Existing non-VS Code clients may still explicitly request an
        // inspection. A static-only client must never be able to launch one,
        // even through an old command or a stale auto-inspection setting.
        if let Some(mode) = settings
            .get("pythonAnalysis")
            .or_else(|| settings.pointer("/python/analysis"))
        {
            self.execution_disabled = mode != "inspection";
        }
        if let Some(v) = settings
            .get("pythonAutoInspect")
            .or_else(|| settings.pointer("/python/autoInspectImports"))
        {
            self.automatic = v == true;
        }
        if self.execution_disabled {
            self.automatic = false;
        }
        if let Some(v) = settings
            .get("pythonInterpreter")
            .or_else(|| settings.pointer("/python/interpreter"))
        {
            self.interpreter = v
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from);
        }
        if let Some(timeout) = settings
            .get("pythonInspectionTimeout")
            .or_else(|| settings.pointer("/python/inspectionTimeout"))
            .and_then(Value::as_u64)
        {
            self.timeout = Some(Duration::from_secs(timeout.clamp(1, 120)));
        }
    }

    pub fn cancel_all(&mut self) {
        self.queue.clear();
        self.automatic_jobs.clear();
        self.live_jobs.clear();
        for job in self.workers.values() {
            job.cancel.store(true, Ordering::Release);
        }
        for command in self.commands.drain(..) {
            protocol::error(&command.request, -32800, "Inspection cancelled");
        }
    }

    pub fn trusted(&self) -> bool {
        self.trusted
    }

    pub fn has_metadata(&self, uri: &str) -> bool {
        self.imports
            .get(uri)
            .is_some_and(|imports| imports.keys.iter().any(|key| self.loaded.contains_key(key)))
    }

    fn pending(&self, key: &Key) -> bool {
        self.workers
            .get(key)
            .is_some_and(|job| !job.cancel.load(Ordering::Acquire))
            || self.queue.contains(key)
    }

    fn enqueue_refresh(&mut self, key: &Key, live: bool, errors: &mut Vec<String>) -> bool {
        if live && !self.declarations.contains(key) {
            errors.push(format!(
                "{}: load declarations before requesting live metadata",
                key.module
            ));
            return false;
        }
        // Never let a declaration refresh authorize or keep alive a
        // different command's import of executable package code.
        if self.pending(key) && self.live_jobs.contains(key) != live {
            errors.push(format!("{}: another inspection mode is active", key.module));
            return false;
        }
        if !self.pending(key) {
            if self.queue.len() >= MAX_WAITING {
                errors.push(format!("{}: Python inspection queue full", key.module));
                return false;
            }
            if live {
                self.live_jobs.insert(key.clone());
            }
            self.queue.push_front(key.clone());
        }
        self.failures.remove(key);
        true
    }

    fn cancel_job(&mut self, key: &Key) {
        self.automatic_jobs.remove(key);
        self.live_jobs.remove(key);
        self.queue.retain(|job| job != key);
        if let Some(worker) = self.workers.get(key) {
            // Keep its slot until the child has exited. Repeated edits cannot
            // start an unbounded number of processes or stall the event loop.
            worker.cancel.store(true, Ordering::Release);
        }
    }

    pub fn module(&self, uri: &str, module: &str) -> Option<&str> {
        let (directory, interpreter) = self.environments.get(uri)?;
        let key = Key {
            directory: directory.clone(),
            interpreter: interpreter.clone(),
            module: module.to_owned(),
        };
        self.loaded.get(&key).map(String::as_str)
    }

    pub fn busy(&self, uri: &str) -> bool {
        self.imports
            .get(uri)
            .is_some_and(|imports| imports.keys.iter().any(|k| self.pending(k)))
    }

    pub fn known_modules(&self, uri: &str) -> impl Iterator<Item = (&str, &str)> {
        let env = self.environments.get(uri);
        self.loaded.iter().filter_map(move |(key, target)| {
            let (dir, interp) = env?;
            (dir == &key.directory && interp == &key.interpreter)
                .then_some((key.module.as_str(), target.as_str()))
        })
    }
}

impl Server {
    pub fn reset_inspections(&mut self) {
        let state = &mut self.inspections;
        state.cancel_all();
        state.failures.clear();
        state.environments.clear();
        state.imports.clear();
        state.call_reports.clear();
        state.sources.clear();
        state.declarations.clear();
        state.virtual_uris.clear();
        for (_, uri) in state.loaded.drain() {
            self.documents.remove(&uri);
            protocol::notify("u/virtualDocumentChanged", json!({"uri":uri}));
        }
    }

    pub fn configure_inspections(&mut self, settings: &Value) {
        let settings = settings.get("u").unwrap_or(settings);
        self.configure_features(settings);
        let state = &mut self.inspections;
        let previous = (
            state.trusted,
            state.execution_disabled,
            state.interpreter.clone(),
        );
        let old_mode = state.automatic;
        let old_timeout = state.timeout;
        state.configure(settings, false);
        if previous
            != (
                state.trusted,
                state.execution_disabled,
                state.interpreter.clone(),
            )
        {
            self.reset_inspections();
            self.refresh_imports(self.open.iter().cloned().collect());
            self.refresh_editor_features();
        } else if old_mode != state.automatic || old_timeout != state.timeout {
            // Changing how imports are scheduled does not invalidate known
            // signatures. A longer timeout can make failed imports viable.
            if old_timeout != state.timeout {
                state.failures.clear();
            }
            self.schedule_imports();
            protocol::notify("u/pythonStatusChanged", json!({}));
        }
        self.publish_diagnostics();
    }

    pub fn python_status(&self, uri: &str) -> Value {
        let state = &self.inspections;
        let interpreter = state
            .trusted
            .then(|| self.environment(Some(uri)))
            .flatten()
            .map(|(_, interpreter)| interpreter);
        let automatic = interpreter.is_some() && state.automatic;
        let (mut loaded, mut pending, mut failed, mut available) = (vec![], vec![], vec![], vec![]);
        let mut declarations = vec![];
        let doc = self.documents.get(uri).filter(|_| self.open.contains(uri));
        let entries = state.imports.get(uri);
        for key in entries.into_iter().flat_map(|imports| &imports.keys) {
            let target = if state.pending(key) {
                &mut pending
            } else if state.failures.contains(key) {
                &mut failed
            } else if state.loaded.contains_key(key) {
                if state.declarations.contains(key) {
                    declarations.push(&key.module);
                }
                &mut loaded
            } else {
                &mut available
            };
            target.push(&key.module);
        }
        let mut imports = Vec::new();
        if let Some((doc, entries)) = doc.zip(entries)
            && interpreter.is_some()
        {
            for (module, span) in &entries.sites {
                if !pending.contains(&module) {
                    imports.push(json!({"module":module,"range":doc.range(span.clone())}));
                }
            }
        }
        json!({
            "interpreter":interpreter,"declarations":declarations,"loaded":loaded,
            "failed":failed,"pending":pending,"available":available,"automatic":automatic,
            "version":doc.and_then(|d| d.version),"imports":imports,
        })
    }

    pub fn refresh_editor_features(&mut self) {
        self.inspections.sequence += 1;
        let seq = self.inspections.sequence;
        protocol::notify("u/pythonStatusChanged", json!({}));
        if self.semantic_refresh {
            protocol::request(
                &format!("u/refresh/{seq}"),
                "workspace/semanticTokens/refresh",
                Value::Null,
            );
        }
        if self.inlay_refresh {
            protocol::request(
                &format!("u/inlay/{seq}"),
                "workspace/inlayHint/refresh",
                Value::Null,
            );
        }
    }

    /// A language client may launch the process in its first workspace
    /// folder. Another folder must never inherit that folder's local Python
    /// just because the process happens to run there.
    fn workspace_interpreter(&self, directory: &Path) -> Option<PathBuf> {
        let root = self
            .roots
            .iter()
            .filter(|root| directory.starts_with(root))
            .max_by_key(|root| root.components().count())
            .map(PathBuf::as_path)
            .or_else(|| self.roots.is_empty().then_some(directory))?;
        if let Some(interpreter) = &self.inspections.interpreter {
            return Some(interpreter.clone());
        }
        Some(u_project::workspace_python_interpreter(directory, root))
    }

    pub(super) fn environment(&self, uri: Option<&str>) -> Option<(PathBuf, PathBuf)> {
        if !self.inspections.trusted || self.roots.is_empty() && self.inspections.require_folder {
            return None;
        }
        // An explicitly supplied, invalid URI must never fall back to the root.
        let directory = match uri {
            Some(uri) => canonical(&file_uri_to_path(uri)?).parent()?.to_path_buf(),
            None => self
                .roots
                .first()
                .cloned()
                .or_else(|| std::env::current_dir().ok())?,
        };
        if !directory.is_dir() {
            return None;
        }
        let interpreter = self.workspace_interpreter(&directory)?;
        Some((directory, interpreter))
    }

    pub(super) fn valid_inspection_graph(&self, uri: &str) -> bool {
        self.documents.get(uri).is_some_and(|doc| doc.graph_checked)
            && !self.reports.get(uri).is_some_and(|issues| {
                issues.iter().any(|issue| {
                    issue
                        .path
                        .file_name()
                        .is_some_and(|f| f == "u.toml" || f == "u.lock")
                })
            })
    }

    /// Both the static projection and opt-in inspection must use the same
    /// workspace graph. A checked .ui or local U module always wins.
    pub(super) fn python_imports(&self, uri: &str) -> Vec<&crate::index::Import> {
        let doc = &self.documents[uri];
        let index = doc.index();
        let mut sources = Vec::new();
        if !self.valid_inspection_graph(uri) {
            return sources;
        }
        for import in &index.imports {
            let name = import.path.join(".");
            if import.is_mod
                || (!import.dynamic && (name == "python" || name.starts_with("python.")))
                || !python_inspect::valid_module(&name)
            {
                continue;
            }
            if import.dynamic && doc.modules.contains_key("python") {
                // A local U module named python shadows the standard bridge.
                continue;
            }
            if !import.dynamic {
                let local = doc.modules.contains_key(&name)
                    || name
                        .rsplit_once('.')
                        .is_some_and(|(prefix, _)| doc.modules.contains_key(prefix));
                if local {
                    continue;
                }
            }
            if doc.text.get(import.site.clone()).is_some() {
                sources.push(import);
            }
        }
        sources
    }

    fn document_imports(&self, uri: &str, directory: &Path, interpreter: &Path) -> DocumentImports {
        let mut imports = DocumentImports::default();
        let Some(doc) = self.documents.get(uri) else {
            return imports;
        };
        let index = doc.index();
        if index.imports.is_empty() {
            return imports;
        }
        let mut bindings = HashMap::new();
        for import in self.python_imports(uri) {
            let name = import.path.join(".");
            let key = Key {
                directory: directory.to_path_buf(),
                interpreter: interpreter.to_path_buf(),
                module: name,
            };
            if let Some(id) = import.binding {
                bindings.insert(id, key.clone());
            }
            // Keep positions from the exact import accepted above. A dynamic
            // import and a local U binding may spell the same module name.
            imports
                .sites
                .push((key.module.clone(), import.site.clone()));
            imports.keys.insert(key);
        }
        if bindings.is_empty() {
            return imports;
        }
        // Follow only module objects actually referenced in source, never the
        // entire import graph exposed by a large package.
        for (i, t) in index.tokens.iter().enumerate() {
            if t.kind != TokenKind::Ident || index.token(i + 1) != "." || index.is_member(i) {
                continue;
            }
            let Some(id) = index.local(&t.text, t.span.start) else {
                continue;
            };
            let Some(base) = bindings.get(&id) else {
                continue;
            };
            let mut key = base.clone();
            for step in 1..=8 {
                let member = i + step * 2;
                if index.token(member + 1) != "." {
                    break;
                }
                let Some(module) = self
                    .inspections
                    .loaded
                    .get(&key)
                    .and_then(|uri| self.documents.get(uri))
                else {
                    break;
                };
                let Some(child) = module
                    .index()
                    .local(index.token(member), 0)
                    .and_then(|id| module.foreign.get(&id))
                    .and_then(|def| def.module.clone())
                else {
                    break;
                };
                key.module = child;
                imports.keys.insert(key.clone());
            }
        }
        imports
    }

    /// A checked U wrapper can resolve its own Python aliases even when its
    /// editor tab is closed. Share the caller's exact environment only with
    /// dependencies in the same canonical directory. These entries authorize
    /// cache lookups, never import scheduling or refresh commands.
    fn share_cached_environments(&mut self) {
        self.inspections
            .environments
            .retain(|uri, _| self.open.contains(uri) || uri.starts_with("python://"));
        if self.inspections.loaded.is_empty() {
            return;
        }
        for uri in &self.open {
            if !self.valid_inspection_graph(uri) {
                continue;
            }
            let Some(env) = self.inspections.environments.get(uri).cloned() else {
                continue;
            };
            for path in &self.documents[uri].dependencies {
                if path.parent() == Some(env.0.as_path())
                    && let Some(other) = self.path_uris.get(path)
                    && !self.open.contains(other)
                    && self
                        .documents
                        .get(other)
                        .is_some_and(|doc| doc.graph_checked)
                {
                    self.inspections
                        .environments
                        .insert(other.clone(), env.clone());
                }
            }
        }
    }

    /// Only re-scan bindings in documents whose graph or metadata changed.
    pub fn refresh_imports(&mut self, uris: Vec<String>) {
        if !self.inspections.trusted {
            return;
        }
        let mut changed = false;
        for uri in uris {
            self.inspections.call_reports.remove(&uri);
            if let Some((directory, interpreter)) = self.environment(Some(&uri)) {
                let imports = self.document_imports(&uri, &directory, &interpreter);
                let state = &mut self.inspections;
                state
                    .environments
                    .insert(uri.clone(), (directory, interpreter));
                changed |= state.imports.get(&uri) != Some(&imports);
                state.imports.insert(uri, imports);
            } else {
                self.inspections.environments.remove(&uri);
                changed |= self.inspections.imports.remove(&uri).is_some();
            }
        }
        self.inspections
            .imports
            .retain(|uri, _| self.open.contains(uri));
        self.inspections
            .call_reports
            .retain(|uri, _| self.open.contains(uri));
        for command in &mut self.inspections.commands {
            command.snapshots.retain(|uri, snapshot| {
                self.open.contains(uri)
                    && self
                        .documents
                        .get(uri)
                        .is_some_and(|d| d.snapshot == *snapshot)
            });
        }
        self.share_cached_environments();
        self.schedule_imports();
        if changed {
            protocol::notify("u/pythonStatusChanged", json!({}));
        }
    }

    /// Graph analysis and metadata events invalidate only affected entries.
    /// Avoid re-running the type resolver on every call in every open buffer
    /// when publishing diagnostics for a single keystroke in another file.
    pub fn inspected_call_reports(&mut self, uri: &str) -> &[Value] {
        if !self.open.contains(uri)
            || !self.python_diagnostics
            || !self.inspections.trusted()
            || !(self.inspections.has_metadata(uri)
                || (self.documents[uri].dependencies.len() > 1
                    && self.inspections.known_modules(uri).next().is_some()))
        {
            return &[];
        }
        if !self.inspections.call_reports.contains_key(uri) {
            let diagnostics = self.python_call_diagnostics(uri);
            self.inspections
                .call_reports
                .insert(uri.into(), diagnostics);
        }
        &self.inspections.call_reports[uri]
    }

    fn schedule_imports(&mut self) {
        let state = &mut self.inspections;
        let wanted = if state.trusted && state.automatic {
            state
                .imports
                .values()
                .flat_map(|imports| &imports.keys)
                .cloned()
                .collect::<BTreeSet<_>>()
        } else {
            BTreeSet::new()
        };
        // An explicit refresh can share work with auto-inspection. Keep jobs
        // needed by another open buffer or a command, even when one closes.
        let retired: Vec<_> = state
            .automatic_jobs
            .iter()
            .filter(|key| !wanted.contains(*key))
            .cloned()
            .collect();
        for key in retired {
            state.automatic_jobs.remove(&key);
            if !state.commands.iter().any(|cmd| cmd.waiting.contains(&key)) {
                state.cancel_job(&key);
            }
        }
        for key in wanted {
            if state.loaded.contains_key(&key)
                || state.failures.contains(&key)
                || state.pending(&key)
            {
                continue;
            }
            if state.queue.len() >= MAX_WAITING {
                break;
            }
            state.automatic_jobs.insert(key.clone());
            state.queue.push_back(key);
        }
        self.start_workers();
    }

    /// Revalidate a contextual action against the open overlay, its current
    /// graph and interpreter, and the live work queue. Never reinterpret a
    /// stale action as a name supplied explicitly by the user.
    fn contextual_key(&self, uri: &str, version: i64, name: &str) -> Option<Key> {
        if !self.open.contains(uri) || self.documents.get(uri)?.version != Some(version) {
            return None;
        }
        let state = &self.inspections;
        let imports = state.imports.get(uri)?;
        if !imports.sites.iter().any(|(module, _)| module == name) {
            return None;
        }
        let (directory, interpreter) = self.environment(Some(uri))?;
        let key = Key {
            directory,
            interpreter,
            module: name.to_owned(),
        };
        (imports.keys.contains(&key) && !state.pending(&key)).then_some(key)
    }

    pub fn inspect_command(&mut self, request: Value) {
        if request["params"]["command"] != "u.python.inspect" {
            protocol::error(&request, -32602, "Unknown command");
            return;
        }
        if !self.inspections.trusted {
            protocol::error(
                &request,
                -32602,
                "Python inspection requires a trusted workspace",
            );
            return;
        }
        if self.inspections.execution_disabled {
            protocol::error(
                &request,
                -32602,
                "Python inspection is disabled in this analysis mode",
            );
            return;
        }
        let arguments = &request["params"]["arguments"];
        if !arguments.is_null() && !arguments.is_array() {
            protocol::error(&request, -32602, "Expected Python inspection arguments");
            return;
        }
        let mut uri = None;
        let mut context = None;
        let mut live = false;
        let mut modules = Vec::new();
        for arg in arguments.as_array().into_iter().flatten() {
            if let Some(name) = arg.as_str() {
                modules.push(name);
            } else if let Some(value) = arg["uri"].as_str()
                && uri.is_none()
            {
                uri = Some(value);
                live = arg["live"] == true;
                if let Some(version) = arg.get("version") {
                    let Some(version) = version.as_i64() else {
                        protocol::error(&request, -32602, "Expected an integer document version");
                        return;
                    };
                    context = Some((value, version));
                }
            } else {
                protocol::error(
                    &request,
                    -32602,
                    "Expected module names and an optional file URI",
                );
                return;
            }
        }
        if live && modules.is_empty() {
            protocol::error(
                &request,
                -32602,
                "A live inspection requires an explicit module name",
            );
            return;
        }
        let mut errors = Vec::new();
        let mut snapshots = HashMap::new();
        let mut keys = if let Some((uri, version)) = context {
            let [name] = modules.as_slice() else {
                protocol::error(
                    &request,
                    -32602,
                    "A contextual inspection requires one Python import",
                );
                return;
            };
            let Some(key) = self.contextual_key(uri, version, name) else {
                protocol::reply(
                    &request,
                    json!({
                        "inspected":[],
                        "errors":["This import changed or is already being inspected. Refresh Python status and try again."]
                    }),
                );
                return;
            };
            BTreeSet::from([key])
        } else if modules.is_empty() {
            let mut keys = BTreeSet::new();
            for (document, imports) in &self.inspections.imports {
                if uri.is_some_and(|value| value != document) {
                    continue;
                }
                snapshots.insert(document.clone(), self.documents[document].snapshot);
                keys.extend(imports.keys.iter().cloned());
            }
            keys
        } else if let Some((directory, interpreter)) = self.environment(uri) {
            modules
                .into_iter()
                .filter_map(|name| {
                    if !python_inspect::valid_module(name) {
                        errors.push(format!("{name}: invalid module path"));
                        return None;
                    }
                    Some(Key {
                        directory: directory.clone(),
                        interpreter: interpreter.clone(),
                        module: name.to_owned(),
                    })
                })
                .collect()
        } else {
            protocol::error(
                &request,
                -32602,
                "No trusted Python environment for this file",
            );
            return;
        };
        let state = &mut self.inspections;
        keys.retain(|key| state.enqueue_refresh(key, live, &mut errors));
        let pending = Pending {
            request,
            snapshots,
            seen: keys.clone(),
            waiting: keys,
            inspected: Vec::new(),
            errors,
        };
        if pending.waiting.is_empty() {
            pending.reply();
            return;
        }
        state.commands.push(pending);
        self.start_workers();
        protocol::notify("u/pythonStatusChanged", json!({}));
    }

    fn start_workers(&mut self) {
        let state = &mut self.inspections;
        while state.workers.len() < MAX_WORKERS {
            let Some(index) = state
                .queue
                .iter()
                .position(|key| !state.workers.contains_key(key))
            else {
                break;
            };
            let key = state.queue.remove(index).expect("queued job");
            let tx = self.tx.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            let token = cancel.clone();
            let stopping = state.stopping.clone();
            let job = key.clone();
            let live = state.live_jobs.contains(&key);
            let timeout = state.timeout.unwrap_or(Duration::from_secs(60));
            let handle = thread::spawn(move || {
                let result = python_inspect::inspect(&job, timeout, &token, live);
                let mut event = Event::Inspected(Box::new(Completed {
                    key: job,
                    cancel: token.clone(),
                    result,
                }));
                while !stopping.load(Ordering::Acquire) {
                    match tx.try_send(event) {
                        Ok(()) | Err(TrySendError::Disconnected(_)) => break,
                        Err(TrySendError::Full(pending)) => {
                            event = pending;
                            thread::sleep(Duration::from_millis(5));
                        }
                    }
                }
            });
            state.workers.insert(key, Worker { cancel, handle });
        }
    }

    pub fn cancel_inspection(&mut self, id: &Value) {
        let state = &mut self.inspections;
        let Some(i) = state.commands.iter().position(|c| c.request["id"] == *id) else {
            return;
        };
        let pending = state.commands.remove(i);
        protocol::error(&pending.request, -32800, "Inspection cancelled");
        for key in pending.waiting {
            if state.automatic_jobs.contains(&key)
                || state.commands.iter().any(|c| c.waiting.contains(&key))
            {
                continue;
            }
            state.cancel_job(&key);
        }
        self.start_workers();
        protocol::notify("u/pythonStatusChanged", json!({}));
    }

    fn forget_metadata(&mut self, key: &Key) {
        let state = &mut self.inspections;
        state.sources.remove(key);
        state.declarations.remove(key);
        if let Some(uri) = state.loaded.remove(key) {
            state.environments.remove(&uri);
            self.documents.remove(&uri);
            protocol::notify("u/virtualDocumentChanged", json!({"uri":uri}));
        }
    }

    /// The watcher reports normalized paths with the .py or .pyi suffix
    /// removed. Include missing modules (a previous failure may now succeed),
    /// package initialization files and aliases re-exported from other files.
    pub fn invalidate_python(
        &mut self,
        files: &HashSet<PathBuf>,
        environments: &HashSet<PathBuf>,
    ) -> bool {
        let state = &self.inspections;
        if (files.is_empty() && environments.is_empty()) || !state.trusted {
            return false;
        }
        let affected: HashSet<_> = state
            .loaded
            .keys()
            .chain(state.failures.iter())
            .chain(state.workers.keys())
            .chain(state.queue.iter())
            .filter(|key| {
                if environments
                    .iter()
                    .any(|root| key.directory.starts_with(root))
                {
                    return true;
                }
                if state
                    .sources
                    .get(*key)
                    .is_some_and(|sources| !files.is_disjoint(sources))
                {
                    return true;
                }
                let mut path = key.directory.clone();
                let mut stubs = key.directory.clone();
                for (i, part) in key.module.split('.').enumerate() {
                    path.push(part);
                    if i == 0 {
                        stubs.push(format!("{part}-stubs"));
                    } else {
                        stubs.push(part);
                    }
                    if [&path, &stubs]
                        .iter()
                        .any(|base| files.contains(*base) || files.contains(&base.join("__init__")))
                    {
                        return true;
                    }
                }
                false
            })
            .cloned()
            .collect();
        if affected.is_empty() {
            return false;
        }
        for key in &affected {
            self.forget_metadata(key);
            let state = &mut self.inspections;
            state.failures.remove(key);
            state.cancel_job(key);
            // Explicit inspection is one-shot. A save must not implicitly
            // authorize a second execution while automatic mode is off.
            for command in &mut state.commands {
                if command.waiting.remove(key) {
                    command
                        .errors
                        .push(format!("{}: source changed during inspection", key.module));
                }
            }
        }
        self.reply_finished();
        true
    }

    fn reply_finished(&mut self) {
        let state = &mut self.inspections;
        let mut i = 0;
        while i < state.commands.len() {
            if state.commands[i].waiting.is_empty() {
                state.commands.remove(i).reply();
            } else {
                i += 1;
            }
        }
    }

    pub fn inspection_finished(&mut self, completed: Completed) {
        let Completed {
            key,
            cancel,
            result,
        } = completed;
        let state = &mut self.inspections;
        if !state
            .workers
            .get(&key)
            .is_some_and(|job| Arc::ptr_eq(&cancel, &job.cancel))
        {
            return;
        }
        state.workers.remove(&key);
        if cancel.load(Ordering::Acquire) {
            self.start_workers();
            return;
        }
        state.sequence += 1;
        let automatic = state.automatic_jobs.remove(&key);
        let live = state.live_jobs.remove(&key);
        let failure = match result {
            Ok(inspection) => {
                let uri = state
                    .virtual_uris
                    .entry(key.clone())
                    .or_insert_with(|| format!("python://u/{}/{}.pyi", state.sequence, key.module))
                    .clone();
                state.loaded.insert(key.clone(), uri.clone());
                if inspection.declarations {
                    state.declarations.insert(key.clone());
                } else {
                    state.declarations.remove(&key);
                }
                state.failures.remove(&key);
                let doc = &inspection.document;
                // Save local definition paths as well as the module file, so
                // a re-export follows its owner through edits and renames.
                let files = doc
                    .module_source
                    .iter()
                    .chain(&inspection.dependencies)
                    .chain(
                        doc.foreign
                            .values()
                            .filter_map(|def| def.source.as_ref().map(|(file, _)| file)),
                    )
                    .filter(|p| {
                        p.starts_with(&key.directory)
                            || self.roots.iter().any(|root| p.starts_with(root))
                    })
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .map(|p| p.with_extension(""))
                    .collect();
                state.sources.insert(key.clone(), files);
                state.environments.insert(
                    uri.clone(),
                    (key.directory.clone(), key.interpreter.clone()),
                );
                self.documents.insert(uri.clone(), inspection.document);
                protocol::notify("u/virtualDocumentChanged", json!({"uri":uri}));
                if inspection.truncated {
                    protocol::notify(
                        "window/logMessage",
                        json!({"type":2,"message":format!("{}: Python metadata size limit reached",key.module)}),
                    );
                }
                None
            }
            Err(error) => {
                let message = format!("{}: {error}", key.module);
                if automatic {
                    protocol::notify("window/logMessage", json!({"type":2,"message":message}));
                }
                // A failed optional import does not invalidate a successfully
                // parsed stub. A watched source change does invalidate it.
                if !live || !state.declarations.contains(&key) {
                    self.forget_metadata(&key);
                    self.inspections.failures.insert(key.clone());
                }
                Some(message)
            }
        };
        self.refresh_after_inspection(&key, failure.as_deref());
    }

    fn refresh_after_inspection(&mut self, key: &Key, failure: Option<&str>) {
        // A call through a U wrapper may use this module without a matching
        // direct import. Invalidate its diagnostics without adding any such
        // documents to the set of imports a refresh command can follow.
        let state = &mut self.inspections;
        state.call_reports.retain(|uri, _| {
            self.documents[uri].dependencies.len() <= 1
                || !state
                    .environments
                    .get(uri)
                    .is_some_and(|(dir, interpreter)| {
                        *dir == key.directory && *interpreter == key.interpreter
                    })
        });
        let affected: Vec<_> = self
            .inspections
            .imports
            .iter()
            .filter(|(_, imports)| imports.keys.contains(key))
            .map(|(uri, _)| uri.clone())
            .collect();
        // Take a before/after difference over only the documents for which the
        // user explicitly requested a refresh. This prevents a manual command
        // from importing a sibling document's modules in the same directory.
        let mut previous = Vec::new();
        if failure.is_none() {
            for uri in &affected {
                if self
                    .inspections
                    .commands
                    .iter()
                    .any(|cmd| cmd.waiting.contains(key) && cmd.snapshots.contains_key(uri))
                {
                    previous.push((uri.clone(), self.inspections.imports[uri].keys.clone()));
                }
            }
        }
        self.refresh_imports(affected);
        let state = &mut self.inspections;
        let mut commands = std::mem::take(&mut state.commands);
        for cmd in &mut commands {
            if !cmd.waiting.remove(key) {
                continue;
            }
            if let Some(error) = failure {
                cmd.errors.push(error.into());
                continue;
            }
            cmd.inspected.push(key.module.clone());
            for (uri, before) in &previous {
                if !cmd.snapshots.contains_key(uri) {
                    continue;
                }
                let Some(now) = state.imports.get(uri) else {
                    continue;
                };
                let children: Vec<_> = now
                    .keys
                    .difference(before)
                    .filter(|child| {
                        child.directory == key.directory && child.interpreter == key.interpreter
                    })
                    .cloned()
                    .collect();
                for child in children {
                    if cmd.seen.contains(&child) {
                        continue;
                    }
                    if cmd.seen.len() >= MAX_WAITING {
                        cmd.errors
                            .push("Python submodule inspection limit reached".into());
                        cmd.snapshots.clear();
                        break;
                    }
                    cmd.seen.insert(child.clone());
                    if state.enqueue_refresh(&child, false, &mut cmd.errors) {
                        cmd.waiting.insert(child);
                    }
                }
            }
        }
        state.commands = commands;
        self.start_workers();
        // Deliver diagnostics before acknowledging a manual refresh.
        self.publish_diagnostics();
        self.refresh_editor_features();
        self.reply_finished();
    }
}
