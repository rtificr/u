//! JSON-RPC lifecycle and capability routing. Only the event loop mutates
//! documents. Requests see a consistent snapshot including unsaved dependencies.

use crate::{
    document::Document,
    index::Index,
    inspection::{Completed, Inspections},
    protocol::{self, Frame},
    resolve::Id,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, SyncSender},
    },
    thread,
};

pub enum Event {
    Input(io::Result<Frame>),
    Inspected(Box<Completed>),
}

pub struct Server {
    pub documents: BTreeMap<String, Document>,
    // Conversion functions and primitive classes share spellings such as
    // `int`. Keep both declarations independent of the core file order.
    pub core: BTreeMap<String, Id>,
    pub core_types: BTreeMap<String, Id>,
    pub open: HashSet<String>,
    pub overlays: u_project::Overlays,
    pub syntax_cache: u_project::AnalysisCache,
    pub roots: Vec<PathBuf>,
    pub root_aliases: HashMap<PathBuf, PathBuf>,
    pub path_uris: HashMap<PathBuf, String>,
    pub inspections: Inspections,
    pub tx: SyncSender<Event>,
    pub reports: HashMap<String, Vec<u_project::Problem>>,
    pub published: HashMap<String, (Option<i64>, Vec<Value>)>,
    pub semantic_refresh: bool,
    pub inlay_refresh: bool,
    pub snippet_support: bool,
    pub call_snippets: bool,
    pub python_diagnostics: bool,
    pub versioned_edits: bool,
    current: Value,
    cancellations: Arc<Mutex<Vec<Value>>>,
    initialized: bool,
    shutdown: bool,
}

pub fn run() -> io::Result<bool> {
    let (tx, rx) = mpsc::sync_channel(32);
    let mut server = Server::new(tx.clone());
    let cancellations = server.cancellations.clone();
    thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            let frame = protocol::read_message(&mut stdin);
            // The reader can signal cancellation while a query is still
            // traversing the workspace. Document mutation stays serialized.
            if let Ok(Frame::Message(msg)) = &frame
                && msg["method"] == "$/cancelRequest"
                && msg["jsonrpc"] == "2.0"
                && (msg["params"]["id"].is_string() || msg["params"]["id"].is_i64())
            {
                cancellations
                    .lock()
                    .unwrap()
                    .push(msg["params"]["id"].clone());
            }
            let last = matches!(frame, Err(_) | Ok(Frame::Eof));
            if tx.send(Event::Input(frame)).is_err() || last {
                break;
            }
        }
    });
    while let Ok(event) = rx.recv() {
        match event {
            Event::Inspected(result) => {
                if !server.shutdown {
                    server.inspection_finished(*result);
                }
            }
            Event::Input(input) => match input? {
                Frame::BadJson => protocol::error(&json!({"id":null}), -32700, "Parse error"),
                Frame::Message(msg) => {
                    if msg["method"] == "exit" {
                        break;
                    }
                    server.dispatch(msg);
                }
                Frame::Eof => break,
            },
        }
    }
    Ok(server.shutdown)
}

impl Server {
    pub fn new(tx: SyncSender<Event>) -> Self {
        let mut documents = BTreeMap::new();
        let mut core = BTreeMap::new();
        let mut core_types = BTreeMap::new();
        for (&(name, source), (_, program)) in
            u_syntax::CORE_SOURCES.iter().zip(u_syntax::core_programs())
        {
            let mut doc = Document::new(source.into(), None);
            doc.set_index(Index::new(source, Some(program)));
            // Builtins are immutable. Every scalar inference used to walk
            // all workspace documents before reaching these virtual files.
            let uri = format!("u://stdlib/core/{name}");
            for (id, symbol) in doc.index().symbols.iter().enumerate() {
                if symbol.top_level() || symbol.kind == crate::analysis::SymbolKind::EnumMember {
                    let namespace = if symbol.kind.is_type() {
                        &mut core_types
                    } else {
                        &mut core
                    };
                    namespace
                        .entry(symbol.name.clone())
                        .or_insert_with(|| Id(uri.clone(), id));
                }
            }
            documents.insert(uri, doc);
        }
        documents.insert(
            "u://stdlib/python/python.ui".into(),
            Document::new(
                include_str!("../../../stdlib/python/python.ui").into(),
                None,
            ),
        );
        Self {
            documents,
            core,
            core_types,
            tx,
            open: HashSet::new(),
            overlays: HashMap::new(),
            syntax_cache: u_project::AnalysisCache::default(),
            roots: Vec::new(),
            root_aliases: HashMap::new(),
            path_uris: HashMap::new(),
            reports: HashMap::new(),
            published: HashMap::new(),
            inspections: Inspections::default(),
            initialized: false,
            shutdown: false,
            semantic_refresh: false,
            inlay_refresh: false,
            snippet_support: false,
            call_snippets: true,
            python_diagnostics: true,
            versioned_edits: false,
            current: Value::Null,
            cancellations: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancellations.lock().unwrap().contains(&self.current)
    }

    pub fn configure_features(&mut self, settings: &Value) {
        if let Some(enabled) = settings
            .get("callSnippets")
            .or_else(|| settings.pointer("/completion/callSnippets"))
            .and_then(Value::as_bool)
        {
            self.call_snippets = enabled;
        }
        if let Some(enabled) = settings
            .get("pythonDiagnostics")
            .or_else(|| settings.pointer("/python/diagnostics"))
            .and_then(Value::as_bool)
        {
            self.python_diagnostics = enabled;
        }
    }

    fn dispatch(&mut self, msg: Value) {
        let Some(method) = msg["method"].as_str() else {
            if msg.get("id").is_some()
                && (msg.get("result").is_some() || msg.get("error").is_some())
            {
                return;
            }
            protocol::error(&json!({"id":msg["id"]}), -32600, "Invalid request");
            return;
        };
        if msg["jsonrpc"] != "2.0" {
            protocol::error(&json!({"id":msg["id"]}), -32600, "Expected JSON-RPC 2.0");
            return;
        }
        if self.shutdown {
            protocol::error(&msg, -32600, "Server has shut down");
            return;
        }
        let p = &msg["params"];
        if method == "initialize" && !self.initialized {
            self.initialized = true;
            self.semantic_refresh = p
                .pointer("/capabilities/workspace/semanticTokens/refreshSupport")
                == Some(&Value::Bool(true));
            self.inlay_refresh = p.pointer("/capabilities/workspace/inlayHint/refreshSupport")
                == Some(&Value::Bool(true));
            self.snippet_support = p
                .pointer("/capabilities/textDocument/completion/completionItem/snippetSupport")
                == Some(&Value::Bool(true));
            self.configure_features(&p["initializationOptions"]);
            self.versioned_edits = p
                .pointer("/capabilities/workspace/workspaceEdit/documentChanges")
                == Some(&Value::Bool(true));
            self.inspections
                .configure(&p["initializationOptions"], true);
            self.initialize_folders(p);
            protocol::reply(&msg, initialize_result());
            return;
        }
        if !self.initialized {
            protocol::error(&msg, -32002, "Server not initialized");
            return;
        }
        match method {
            "initialize" => protocol::error(&msg, -32600, "Already initialized"),
            "initialized" => {}
            "shutdown" => {
                self.shutdown = true;
                self.inspections.cancel_all();
                protocol::reply(&msg, Value::Null);
            }
            "$/cancelRequest" => {
                self.cancellations
                    .lock()
                    .unwrap()
                    .retain(|id| id != &p["id"]);
                self.cancel_inspection(&p["id"]);
            }
            "textDocument/didOpen" => self.open_document(&p["textDocument"]),
            "textDocument/didChange" => self.change_document(p),
            "textDocument/didClose" => self.close_document(&p["textDocument"]),
            "textDocument/didSave" => self.save_document(&p["textDocument"]),
            "workspace/didChangeWatchedFiles" => self.watched_files(&p["changes"]),
            "workspace/didChangeWorkspaceFolders" => self.change_folders(&p["event"]),
            "workspace/didChangeConfiguration" => self.configure_inspections(&p["settings"]),
            "u/pythonStatus" => {
                let status = self.python_status(p["uri"].as_str().unwrap_or_default());
                protocol::reply(&msg, status);
            }
            "u/pythonProjection" => {
                protocol::reply(&msg, self.python_projection(p).unwrap_or(Value::Null));
            }
            "workspace/executeCommand" => self.inspect_command(msg),
            "u/virtualDocument" => {
                let result = p["uri"]
                    .as_str()
                    .filter(|s| is_virtual(s))
                    .map(document_uri)
                    .and_then(|uri| self.documents.get(uri))
                    .map_or(Value::Null, |doc| Value::String(doc.text.clone()));
                protocol::reply(&msg, result);
            }
            _ if msg.get("id").is_none() => {}
            _ => {
                self.current = msg["id"].clone();
                let result = if self.cancelled() {
                    None
                } else {
                    self.query(method, p)
                };
                if self.cancelled() {
                    protocol::error(&msg, -32800, "Request cancelled");
                } else if let Some(value) = result {
                    protocol::reply(&msg, value);
                } else {
                    protocol::error(&msg, -32601, "Method not found");
                }
                self.current = Value::Null;
            }
        }
    }

    fn query(&self, method: &str, p: &Value) -> Option<Value> {
        Some(match method {
            "completionItem/resolve" => self.resolve_completion(p),
            "codeLens/resolve" => self.resolve_lens(p),
            "workspace/symbol" => self.workspace_symbols(p),
            "typeHierarchy/supertypes" | "typeHierarchy/subtypes" => {
                self.type_hierarchy(method, &p["item"])
            }
            "callHierarchy/incomingCalls" | "callHierarchy/outgoingCalls" => {
                self.call_hierarchy(method, &p["item"])
            }
            _ if method.starts_with("textDocument/") => {
                let Some(uri) = p["textDocument"]["uri"].as_str().map(document_uri) else {
                    return Some(Value::Null);
                };
                let Some(doc) = self.documents.get(uri) else {
                    return Some(Value::Null);
                };
                match method {
                    "textDocument/documentSymbol" => self.document_symbols(uri, doc),
                    "textDocument/foldingRange" => self.folding_ranges(doc),
                    "textDocument/selectionRange" => self.selection_ranges(doc, p),
                    "textDocument/formatting"
                    | "textDocument/rangeFormatting"
                    | "textDocument/onTypeFormatting" => self.format(uri, doc, p, method),
                    "textDocument/codeAction" => self.code_actions(uri, doc, p),
                    "textDocument/documentLink" => self.document_links(uri, doc),
                    "textDocument/semanticTokens/full" | "textDocument/semanticTokens/range" => {
                        self.semantic_tokens(uri, doc, p)
                    }
                    "textDocument/inlayHint" => self.inlay_hints(uri, doc, p),
                    "textDocument/codeLens" => self.code_lenses(uri, doc),
                    _ => {
                        let Some(offset) = doc.checked_offset(&p["position"]) else {
                            return Some(Value::Null);
                        };
                        match method {
                            "textDocument/hover" => self.hover(uri, offset),
                            "textDocument/completion" => self.completion(uri, offset),
                            "textDocument/signatureHelp" => self.signature_help(uri, offset),
                            "textDocument/definition"
                            | "textDocument/declaration"
                            | "textDocument/typeDefinition"
                            | "textDocument/implementation" => self.navigate(uri, offset, method),
                            "textDocument/references" => self.references(
                                uri,
                                offset,
                                p["context"]["includeDeclaration"]
                                    .as_bool()
                                    .unwrap_or(false),
                            ),
                            "textDocument/documentHighlight" => self.highlights(uri, offset),
                            "textDocument/prepareRename" => self.rename(uri, offset, None),
                            "textDocument/rename" => self.rename(
                                uri,
                                offset,
                                Some(p["newName"].as_str().unwrap_or_default()),
                            ),
                            "textDocument/prepareCallHierarchy"
                            | "textDocument/prepareTypeHierarchy" => {
                                self.prepare_hierarchy(uri, offset, method)
                            }
                            _ => return None,
                        }
                    }
                }
            }
            _ => return None,
        })
    }
}

pub fn is_virtual(uri: &str) -> bool {
    uri.starts_with("u://") || uri.starts_with("python://")
}

// A client may forward the line anchor when opening a documentation link
// to a read-only library file. It identifies a position in the same file.
fn document_uri(uri: &str) -> &str {
    if uri.starts_with("u://stdlib/")
        && let Some((source, position)) = uri.split_once("#L")
        && let Some((line, column)) = position.split_once(',')
        && line.parse::<u32>().is_ok()
        && column.parse::<u32>().is_ok()
    {
        return source;
    }
    uri
}

fn initialize_result() -> Value {
    json!({
        "capabilities":{
            "positionEncoding":"utf-16",
            "experimental":{"pythonStatus":true,"pythonProjection":1},
            "textDocumentSync":{"openClose":true,"change":2,"save":{"includeText":false}},
            "hoverProvider":true,
            "completionProvider":{"triggerCharacters":[".",":","\"","'"],"resolveProvider":true},
            "signatureHelpProvider":{"triggerCharacters":["(",",",":"],"retriggerCharacters":[",",":",")"]},
            "definitionProvider":true,"declarationProvider":true,"typeDefinitionProvider":true,
            "implementationProvider":true,"referencesProvider":true,"documentHighlightProvider":true,
            "renameProvider":{"prepareProvider":true},
            "documentSymbolProvider":true,"workspaceSymbolProvider":true,
            "foldingRangeProvider":true,"selectionRangeProvider":true,
            "documentFormattingProvider":true,"documentRangeFormattingProvider":true,
            "documentOnTypeFormattingProvider":{"firstTriggerCharacter":"}","moreTriggerCharacter":[";"]},
            "codeActionProvider":{"codeActionKinds":["quickfix"]},
            "documentLinkProvider":{"resolveProvider":false},
            "semanticTokensProvider":{
                "legend":{
                    "tokenTypes":["namespace","type","class","enum","interface","struct","typeParameter","parameter","variable","property","enumMember","event","function","method","macro","keyword","modifier","comment","string","number","operator"],
                    "tokenModifiers":["declaration","definition","readonly","defaultLibrary"]
                },
                "full":true,"range":true
            },
            "inlayHintProvider":true,"codeLensProvider":{"resolveProvider":true},
            "callHierarchyProvider":true,"typeHierarchyProvider":true,
            "executeCommandProvider":{"commands":["u.python.inspect"]},
            "workspace":{"workspaceFolders":{"supported":true,"changeNotifications":true}}
        },
        "serverInfo":{"name":"u-lsp","version":env!("CARGO_PKG_VERSION")}
    })
}
