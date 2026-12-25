// Couple U document versions to in-memory Pyright buffers. No temporary
// Python file is written, and closing/replacing a worker retires its results.
const { randomUUID } = require("node:crypto");
const path = require("node:path");
const { pathToFileURL, fileURLToPath } = require("node:url");
const { Pyright } = require("./pyright");
const { PythonMap } = require("./pythonMap");
const { environmentMetadata, watchSource } = require("./python");

function isSource(doc) {
  return doc.uri.scheme === "file" && doc.languageId === "u" && /\.u$/i.test(doc.uri.fsPath);
}

function contains(root, file) {
  const rel = path.relative(root, file);
  return !path.isAbsolute(rel) && rel !== ".." && !rel.startsWith(".." + path.sep);
}

function createWorkspace(vscode, { client, settings, output }) {
  const records = new Map();
  const buffers = new Map();
  const workers = new Map();
  const timers = new Map();
  const diagnostics = vscode.languages.createDiagnosticCollection("U · Pyright");
  const log = message => output.appendLine("Pyright · " + message);
  const enabled = () => vscode.workspace.isTrusted && settings().pythonAnalysis === "pyright" &&
    client()?.isRunning() && client().initializeResult?.capabilities?.experimental?.pythonProjection === 1;
  const current = record => record && !record.doc.isClosed && record.doc.version === record.version &&
    records.get(record.doc) === record && enabled();

  function forget(doc) {
    clearTimeout(timers.get(doc));
    timers.delete(doc);
    records.delete(doc);
    diagnostics.delete(doc.uri);
  }

  function detach(doc) {
    const buffer = buffers.get(doc);
    if (!buffer) return;
    buffers.delete(doc);
    buffer.worker.sources.delete(buffer.uri);
    void buffer.worker.py.close(buffer.uri).catch(error => log(error.message));
  }

  function publish(worker, params) {
    const doc = worker.sources.get(params.uri);
    const state = buffers.get(doc)?.state;
    if (!state || state.epoch !== worker.epoch || state.sequence !== params.version) return;
    state.published = params;
    const record = records.get(doc);
    if (!current(record) || record.state !== state || !settings().pythonDiagnostics) return;
    const items = record.map.diagnostics(params.diagnostics).map(({ range, code, message, severity }) => {
      const advisory = code === "reportArgumentType" || code.startsWith("reportOptional");
      const missing = code === "reportMissingImports";
      const level = missing ? vscode.DiagnosticSeverity.Information :
        severity === 1 && !advisory ? vscode.DiagnosticSeverity.Error : vscode.DiagnosticSeverity.Warning;
      const item = new vscode.Diagnostic(new vscode.Range(
        range.start.line, range.start.character, range.end.line, range.end.character
      ), missing ? message + ". Python environment: " + (worker.interpreter || "Automatic") +
        ". Use Quick Fix to select an interpreter or manage project packages." : message, level);
      item.source = "U · Pyright";
      item.code = code;
      return item;
    });
    diagnostics.set(doc.uri, items);
  }

  function retire(worker) {
    if (workers.get(worker.key) !== worker) return;
    workers.delete(worker.key);
    for (const doc of worker.sources.values()) {
      if (buffers.get(doc)?.worker === worker) buffers.delete(doc);
    }
    for (const [doc, record] of records) if (record.worker === worker) forget(doc);
    worker.sources.clear();
    return worker.py.dispose();
  }

  // Sync open buffers, including a change that VS Code delivers before its
  // separate isDirty notification. Closing the buffer restores disk state.
  function localPython(worker, doc) {
    return doc.uri.scheme === "file" && /\.pyi?$/i.test(doc.uri.fsPath) &&
      contains(worker.root, doc.uri.fsPath) && watchSource(path.relative(worker.root, doc.uri.fsPath));
  }

  async function overlay(worker, doc) {
    if (!localPython(worker, doc) || worker.py.closed) return;
    const uri = pathToFileURL(doc.uri.fsPath).href;
    if (!doc.isClosed) await worker.py.update(uri, doc.getText());
    else await worker.py.close(uri);
  }

  function acquire(doc, interpreter) {
    const directory = path.dirname(doc.uri.fsPath);
    const root = vscode.workspace.getWorkspaceFolder(doc.uri)?.uri.fsPath || directory;
    const key = JSON.stringify([root, directory, interpreter]);
    const previous = workers.get(key);
    if (previous && !previous.py.closed) {
      workers.delete(key);
      workers.set(key, previous);
      return previous;
    }
    // Keep virtual environments and sibling module search paths separate.
    // Bound the number of language servers in a large multi-root window.
    if (workers.size >= 3) void retire(workers.values().next().value);
    const worker = { key, root, interpreter, sources: new Map(), epoch: 0 };
    const paths = vscode.workspace.getConfiguration("python.analysis", doc.uri).get("extraPaths", []);
    const extraPaths = (Array.isArray(paths) ? paths : []).filter(p => typeof p === "string" && p)
      .map(p => path.resolve(root, p.replaceAll("${workspaceFolder}", () => root)));
    worker.py = new Pyright({
      root, directory, interpreter, extraPaths, log,
      diagnostics: params => publish(worker, params),
      onExit: () => {
        log("Language server exited unexpectedly. A new query will restart it.");
        void retire(worker);
      }
    });
    workers.set(key, worker);
    worker.ready = worker.py.ready.then(async () => {
      if (workers.get(key) !== worker || !enabled()) return;
      await Promise.all(vscode.workspace.textDocuments.map(doc => overlay(worker, doc)));
    }).catch(error => {
      void retire(worker);
      throw error;
    });
    return worker;
  }

  // Cache both positive and negative U decisions. A pure U file, an untrusted
  // buffer or an import resolved to .ui will not start a Python service.
  function projection(doc) {
    if (!enabled() || !isSource(doc) || doc.isClosed) return;
    const prior = records.get(doc);
    if (current(prior)) return prior.result;
    const version = doc.version;
    const record = { doc, version, hints: new Map() };
    records.set(doc, record);
    record.result = client().sendRequest("u/pythonProjection", {
      uri: doc.uri.toString(), version
    }).then(data => {
      if (!current(record)) return;
      if (!data || data.version !== version) {
        detach(doc);
        return;
      }
      record.dependencies = new Set((data.dependencies || []).map(uri => fileURLToPath(uri)));
      record.map = new PythonMap(data);
      record.open = () => record.opening ??= connect(record, data);
      return record;
    }).catch(error => {
      if (current(record)) {
        forget(doc);
        log(error.message);
      }
    });
    return record.result;
  }

  async function connect(record, data) {
    if (!current(record)) return;
    const doc = record.doc;
    const worker = record.worker = acquire(doc, data.interpreter);
    await worker.ready;
    if (!current(record) || workers.get(worker.key) !== worker) return;
    if (buffers.get(doc)?.worker !== worker) {
      detach(doc);
      const uri = pathToFileURL(path.join(path.dirname(doc.uri.fsPath), "__ulang_" + randomUUID() + ".py")).href;
      buffers.set(doc, { worker, uri });
      worker.sources.set(uri, doc);
    }
    const buffer = buffers.get(doc);
    record.uri = buffer.uri;
    // Formatting or comments may move every U span without changing any
    // Python input. Reuse answers in generated coordinates, then map them
    // through the new U links. Python edits invalidate the entire epoch.
    const prior = buffer.state;
    if (prior && prior.epoch === worker.epoch && prior.text === data.text && prior.sequence) {
      record.state = prior;
      if (prior.published) publish(worker, prior.published);
    } else {
      const state = record.state = buffer.state = {
        text: data.text, epoch: worker.epoch, hovers: new Map()
      };
      state.sequence = await worker.py.update(record.uri, data.text);
    }
    if (current(record)) return worker.py;
  }

  async function query(record, method, position, token) {
    if (!current(record) || token?.isCancellationRequested) return;
    try {
      const py = await record.open();
      if (!py || !current(record) || token?.isCancellationRequested) return;
      const key = position.line + ":" + position.character;
      const state = record.state;
      if (method === "hover" && state.hovers.has(key)) return state.hovers.get(key);
      if (method === "completion" && state.completion?.key === key &&
          state.completion.expires > Date.now()) return state.completion.result;
      const result = method === "keywords"
        ? await py.keywords(record.uri, position, record.map.lines, token)
        : await py.query(record.uri, method, position, token);
      if (!current(record) || token?.isCancellationRequested) return;
      if (method === "hover" && result?.contents?.value?.length < 8192 && state.hovers.size < 100) {
        state.hovers.set(key, result);
      }
      if (method === "completion" && result?.items?.length && result.items.length < 2000) {
        // Pyright asks for a fresh list after typing. A prefix edit changes
        // either the generated text or key. Also bound reuse during indexing.
        state.completion = { key, result, expires: result.isIncomplete ? Date.now() + 5000 : Infinity };
      }
      return result;
    } catch (error) {
      if (current(record) && !token?.isCancellationRequested) log(error.message);
    }
  }

  function schedule(doc) {
    if (!isSource(doc)) return;
    forget(doc);
    if (!enabled() || doc.isClosed) return;
    timers.set(doc, setTimeout(async () => {
      timers.delete(doc);
      try {
        const record = await projection(doc);
        await record?.open();
      } catch (error) {
        if (enabled()) log(error.message);
      }
    }, 220));
  }

  function refresh() {
    for (const doc of vscode.workspace.textDocuments) {
      if (isSource(doc)) schedule(doc);
    }
  }

  // A helper may start returning a Python object without changing the
  // importing file. Recheck previous negative decisions in that folder too.
  function dependents(file) {
    if (!enabled()) return;
    for (const [source, record] of records) {
      if (file === source.uri.fsPath) continue;
      if (record.dependencies?.has(file) || (!record.dependencies &&
          path.dirname(source.uri.fsPath) === path.dirname(file))) schedule(source);
    }
  }

  function sourceChanged(doc) {
    if (isSource(doc)) {
      if (doc.isClosed) {
        forget(doc);
        detach(doc);
      } else schedule(doc);
      dependents(doc.uri.fsPath);
    } else if (doc.uri.scheme === "file" && /\.ui$/i.test(doc.uri.fsPath)) refresh();
    else pythonChanged(doc);
  }

  function pythonChanged(doc) {
    if (!enabled() || doc.uri.scheme !== "file" || !/\.pyi?$/i.test(doc.uri.fsPath)) return;
    for (const worker of workers.values()) {
      if (!localPython(worker, doc)) continue;
      worker.epoch++;
      void worker.ready.then(() => overlay(worker, doc)).catch(error => log(error.message));
      for (const source of worker.sources.values()) schedule(source);
    }
  }

  function watched(event) {
    if (!enabled()) return;
    const file = fileURLToPath(event.uri);
    if (/\.pyi?$/i.test(file) || path.basename(file) === "py.typed") {
      for (const worker of workers.values()) {
        if (!contains(worker.root, file)) continue;
        worker.epoch++;
        void worker.ready.then(() => worker.py.rpc.sendNotification("workspace/didChangeWatchedFiles", {
          changes: [event]
        })).catch(error => log(error.message));
        for (const source of worker.sources.values()) schedule(source);
      }
    } else if (environmentMetadata(file) || path.basename(file) === "pyrightconfig.json") {
      for (const worker of workers.values()) {
        if (contains(worker.root, file)) void retire(worker);
      }
      refresh();
    } else if (file.endsWith(".u") && event.type === 2) {
      dependents(file);
    } else {
      // A new U module or .ui can take precedence over a Python package.
      refresh();
    }
  }

  async function reset() {
    for (const timer of timers.values()) clearTimeout(timer);
    timers.clear();
    records.clear();
    buffers.clear();
    diagnostics.clear();
    await Promise.all([...workers.values()].map(retire));
  }

  const subscriptions = [
    diagnostics,
    vscode.workspace.onDidOpenTextDocument(sourceChanged),
    vscode.workspace.onDidChangeTextDocument(({ document, contentChanges }) => {
      if (contentChanges.length) sourceChanged(document);
    }),
    vscode.workspace.onDidCloseTextDocument(sourceChanged)
  ];
  return { enabled, current, projection, query, watched, refresh, reset, subscriptions, log };
}

module.exports = { createWorkspace };
