const path = require("node:path");
const vscode = require("vscode");
const { LanguageClient, TransportKind, State, RevealOutputChannelOn } = require("vscode-languageclient/node");
const tasks = require("./tasks");
const packages = require("./packages");
const manifest = require("./manifest");
const libraryDocs = require("./libraryDocs");
const selection = require("./selection");
const python = require("./python");
const { createWorkspace } = require("./pythonWorkspace");
const { createFeatures } = require("./pythonFeatures");

let session;
const selector = [{ scheme: "file", language: "u" }];
const sourceDocument = doc => doc?.languageId === "u" && doc.uri.scheme === "file";

function activeSource() {
  const doc = vscode.window.activeTextEditor?.document;
  if (sourceDocument(doc)) return doc;
}

function packageDocument() {
  const doc = vscode.window.activeTextEditor?.document;
  return manifest.isManifest(doc) ? doc : activeSource();
}

async function showReferences(uri, position, ranges) {
  const point = p => new vscode.Position(p.line, p.character);
  const locations = ranges.map(({ uri, range }) =>
    new vscode.Location(vscode.Uri.parse(uri), new vscode.Range(point(range.start), point(range.end)))
  );
  return vscode.commands.executeCommand(
    "editor.action.showReferences", vscode.Uri.parse(uri), point(position), locations
  );
}

function createSession(context) {
  let client;
  let serverCommand;
  let environmentVersion = 0;
  let disposed = false;
  let started = false;
  let pending = Promise.resolve();
  let phase = "Idle";
  let activeStatus;
  let timer;
  let generation = 0;
  const sources = vscode.workspace.createFileSystemWatcher("**/*.{u,ui,py,pyi}");
  const manifests = vscode.workspace.createFileSystemWatcher("**/u.toml");
  const typing = vscode.workspace.createFileSystemWatcher("**/{py.typed,pyrightconfig.json,pyproject.toml,u.lock,uv.lock}");
  const environments = vscode.workspace.createFileSystemWatcher("**/.venv/{pyvenv.cfg,.ulang-updated}");
  const installed = vscode.workspace.createFileSystemWatcher("**/.u/installed");
  const manual = python.inspections(
    () => new vscode.CancellationTokenSource(),
    active => { void vscode.commands.executeCommand("setContext", "u.inspectingPython", active); }
  );
  const changes = new vscode.EventEmitter();
  const metadata = new vscode.EventEmitter();
  const output = vscode.window.createOutputChannel("U Language Server");
  const analysis = createWorkspace(vscode, { client: () => client, settings, output });
  const features = createFeatures(vscode, analysis, settings);
  const runner = selection.createRunner(vscode);
  const manager = packages.createManager(vscode, {
    config, refresh: () => started ? enqueue(restart) : updateStatus(true), selectInterpreter
  });
  const status = vscode.window.createStatusBarItem("ulang.tools", vscode.StatusBarAlignment.Right, 20);
  status.name = "U language tools";
  status.command = "u.showStatus";

  // A loose file has no workspace settings. Keep choices local to this
  // window rather than accidentally granting Python inspection globally.
  const transient = new Map();
  function config() {
    const settings = vscode.workspace.getConfiguration("u");
    return { get: (key, fallback) => transient.get(key) ?? settings.get(key, fallback) };
  }

  function settings() {
    const c = config();
    const pythonAnalysis = c.get("python.analysis", "pyright");
    return {
      workspaceTrusted: vscode.workspace.isTrusted,
      pythonInterpreter: c.get("python.interpreter", ""),
      pythonAnalysis,
      pythonAutoInspect: pythonAnalysis === "inspection" && c.get("python.autoInspectImports", false),
      pythonInspectionTimeout: c.get("python.inspectionTimeout", 60),
      pythonDiagnostics: c.get("python.diagnostics", true),
      callSnippets: c.get("completion.callSnippets", true)
    };
  }

  function supportsStatus() {
    return client?.initializeResult?.capabilities?.experimental?.pythonStatus === true;
  }

  function renderStatus() {
    if (disposed) return;
    if (manifest.isManifest(packageDocument())) {
      status.text = "$(package) U · Packages";
      status.tooltip = "Manage U and Python dependencies for this project.";
      return status.show();
    }
    if (!activeSource()) return status.hide();
    const config = settings();
    const interpreter = activeStatus?.interpreter || config.pythonInterpreter;
    let info = python.summary(activeStatus, activeStatus?.automatic ?? config.pythonAutoInspect, interpreter);
    if (config.pythonAnalysis === "off") {
      info = { text: "$(code) U", detail: "Python analysis off. U interfaces remain available." };
    } else if (config.pythonAnalysis === "pyright" && activeStatus?.interpreter !== null) {
      info = analysis.enabled()
        ? { text: "$(code) U · Pyright", detail: "Static Python analysis · " + (interpreter || "Automatic") }
        : { text: "$(warning) U · Update u-lsp", detail: "Pyright needs a matching u-lsp. Build and select the updated executable." };
    }
    if (phase === "Ready") status.text = info.text;
    else if (phase === "Starting") status.text = "$(sync~spin) U · Starting";
    else status.text = "$(warning) U · Server offline";
    status.tooltip = "U language server · " + phase + "\n" + info.detail +
      "\n\nSelect to configure IntelliSense, refresh imports or restart the server.";
    status.show();
  }

  // Debounce edits and ignore responses for an older server, file or version.
  function updateStatus(reset = false, delay = 60) {
    if (disposed) return;
    const requestId = ++generation;
    clearTimeout(timer);
    if (reset) activeStatus = undefined;
    renderStatus();
    const document = activeSource();
    if (!document || !client?.isRunning() || !supportsStatus()) return;
    const uri = document.uri.toString();
    const version = document.version;
    timer = setTimeout(async () => {
      try {
        const result = await client.sendRequest("u/pythonStatus", { uri });
        if (disposed || requestId !== generation || activeSource() !== document) return;
        if (document.version !== version || (result.version !== undefined && result.version !== version)) return;
        activeStatus = { ...result, uri, version, generation: requestId };
        renderStatus();
      } catch (error) {
        if (!disposed && generation === requestId) output.appendLine("Python status: " + error.message);
      }
    }, delay);
  }

  function report(error) {
    if (disposed) return;
    const message = error.message || String(error);
    output.appendLine(message);
    void vscode.window.showErrorMessage("U language server: " + message,
      ...(client?.isRunning() ? [] : ["Select u-lsp"]), "Show Log"
    ).then(choice => {
      if (choice === "Show Log") output.show(true);
      if (choice === "Select u-lsp") return selectServer();
    });
  }

  // Serialize startup, settings and shutdown so a corrected configuration can
  // recover from a failed start without requiring an editor reload.
  function enqueue(operation) {
    if (operation === restart) started = true;
    pending = pending.then(operation).catch(report);
    return pending;
  }

  // A workspace may contain a u.toml without an open U file. Manifest
  // editing and package tasks alone never need to launch the native server.
  function ensureStarted() {
    return started || disposed ? pending : enqueue(restart);
  }

  async function stop() {
    manual.cancelAll();
    const previous = client;
    client = undefined;
    metadata.fire();
    await Promise.all([analysis.reset(), previous?.dispose()]);
  }

  async function restart() {
    ++environmentVersion;
    phase = "Starting";
    updateStatus(true);
    await stop();
    if (disposed || !vscode.workspace.isTrusted) return;
    const command = tasks.serverPath(config());
    serverCommand = command;
    output.appendLine("Starting " + command);
    const next = new LanguageClient(
      "u-language-server",
      "U Language Server",
      { command, transport: TransportKind.stdio },
      {
        documentSelector: selector,
        outputChannel: output,
        revealOutputChannelOn: RevealOutputChannelOn.Never,
        synchronize: { fileEvents: [sources, manifests, typing, environments, installed] },
        initializationOptions: settings,
        middleware: {
          ...features,
          workspace: {
            async didChangeWatchedFile(event, forward) {
              const uri = vscode.Uri.parse(event.uri);
              if (!disposed && vscode.workspace.isTrusted && uri.scheme === "file" &&
                  python.watchSource(vscode.workspace.asRelativePath(uri, false))) {
                await forward(event);
                analysis.watched(event);
                if (python.environmentMetadata(uri.fsPath)) updateStatus(true);
              }
            }
          },
          provideCompletionItem(doc, position, context, token, forward) {
            if (analysis.enabled()) return features.provideCompletionItem(doc, position, context, token, forward);
            const version = doc.version;
            const complete = () => !disposed && client === next && !doc.isClosed && doc.version === version
              ? forward(doc, position, context, token) : null;
            if (!supportsStatus() || settings().pythonAnalysis !== "inspection") return complete();
            const member = context.triggerCharacter === "." ||
              /\.\s*\w*$/.test(doc.lineAt(position.line).text.slice(0, position.character));
            return member ? python.completeAfterInspection(complete, token, metadata.event) : complete();
          }
        }
      }
    );
    next.onNotification("u/virtualDocumentChanged", ({ uri }) => changes.fire(vscode.Uri.parse(uri)));
    next.onNotification("u/pythonStatusChanged", () => {
      if (client !== next) return;
      metadata.fire();
      updateStatus();
    });
    next.onDidChangeState(({ newState }) => {
      if (client !== next) return;
      phase = newState === State.Running ? "Ready" : newState === State.Starting ? "Starting" : "Stopped";
      if (newState === State.Running) analysis.refresh();
      else void analysis.reset();
      updateStatus(true);
    });
    try {
      await next.start();
      client = next;
      phase = "Ready";
      analysis.refresh();
    } catch (error) {
      phase = "Stopped";
      await next.dispose().catch(() => {});
      throw error;
    } finally {
      updateStatus(true);
    }
  }

  function reconfigure() {
    return enqueue(async () => {
      if (client?.isRunning()) {
        await client.sendNotification("workspace/didChangeConfiguration", { settings: settings() });
      }
      updateStatus(true);
    });
  }

  async function set(key, value) {
    if (!vscode.workspace.isTrusted || disposed) return;
    if (vscode.workspace.workspaceFolders?.length) {
      await vscode.workspace.getConfiguration("u").update(key, value, vscode.ConfigurationTarget.Workspace);
      return pending;
    }
    transient.set(key, value);
    if (key === "python.interpreter") {
      ++environmentVersion;
      manual.cancelAll();
    }
    return ["languageServer.path", "python.analysis", "python.interpreter"].includes(key)
      ? enqueue(restart) : reconfigure();
  }

  async function request(method, params, token, current = () => true) {
    await pending;
    if (disposed || token?.isCancellationRequested || !vscode.workspace.isTrusted || !current()) {
      throw new vscode.CancellationError();
    }
    if (!client?.isRunning()) throw new Error("The server is unavailable. Check the u-lsp executable.");
    return client.sendRequest(method, params, token);
  }

  async function inspectPython(argument, expectedUri, expectedVersion, { live = false, site = false } = {}) {
    if (!vscode.workspace.isTrusted) return;
    if (settings().pythonAnalysis !== "inspection") {
      void vscode.window.showInformationMessage("Python inspection is disabled. Use U: Configure Python IntelliSense to opt in.");
      return;
    }
    const doc = activeSource();
    const uri = doc?.uri.toString();
    if ((live || site) && (!expectedUri || !Number.isInteger(expectedVersion) || !python.validModule(argument))) return;
    if (expectedUri && expectedUri !== uri) return;
    if (expectedVersion !== undefined && doc?.version !== expectedVersion) return;
    const validTarget = tasks.inspectionTarget(vscode, doc);
    if (!validTarget) return;
    await ensureStarted();
    if (disposed || doc !== activeSource() || !validTarget() || settings().pythonAnalysis !== "inspection" ||
        (expectedVersion !== undefined && doc?.version !== expectedVersion)) return;
    const environment = environmentVersion;
    const current = () => !disposed && environment === environmentVersion && doc === activeSource() && validTarget();
    const input = typeof argument === "string" ? argument : await vscode.window.showInputBox({
      title: "Inspect a trusted Python module",
      prompt: "Inspection can execute import code. Leave blank to refresh Python imports in the active U file.",
      placeHolder: "collections",
      validateInput: value => value.trim() && !python.validModule(value.trim()) ? "Enter a Python module name." : undefined
    });
    if (input === undefined || !current()) return;
    const module = input.trim();
    if (module && !python.validModule(module)) throw new Error("Invalid Python module name.");
    if (uri && activeStatus?.uri === uri && activeStatus.interpreter === null) {
      return vscode.window.showWarningMessage("Open a U file in a trusted workspace folder to inspect Python.");
    }
    if (!module && !uri) return vscode.window.showWarningMessage("Open a U file to refresh its Python imports.");
    const args = module ? [module] : [];
    if (uri) {
      const target = { uri };
      if (live) target.live = true;
      // Ask the server to recheck the exact import after the lightbulb was
      // opened. A palette or status-menu request can name other modules.
      if (site) target.version = expectedVersion;
      args.push(target);
    }
    return vscode.window.withProgress({
      location: vscode.ProgressLocation.Notification,
      title: "U is inspecting " + (module || "Python imports"),
      cancellable: true
    }, async (_, progress) => {
      try {
        const result = await manual.run(progress, async token => {
          if (live) {
            const info = await request("u/pythonStatus", { uri }, token, current);
            if (info.interpreter === null || !python.moduleGroups(info).declarations.includes(module)) return;
          }
          return request("workspace/executeCommand", {
            command: "u.python.inspect", arguments: args
          }, token, current);
        });
        if (!current() || progress.isCancellationRequested) return;
        if (result) {
          if (result.errors.length) {
            result.errors.forEach(message => output.appendLine(message));
            void vscode.window.showWarningMessage(result.errors[0], "Show Log", "Select Interpreter").then(choice => {
              if (!current()) return;
              if (choice === "Show Log") output.show(true);
              if (choice === "Select Interpreter") return selectInterpreter();
            });
          } else {
            const message = result.inspected.length ? "Inspected " + result.inspected.join(", ") : "No Python imports to inspect.";
            vscode.window.setStatusBarMessage("U · " + message, 3500);
          }
        }
        return result;
      } catch (error) {
        if (current() && !progress.isCancellationRequested && !(error instanceof vscode.CancellationError)) report(error);
      } finally {
        updateStatus();
      }
    });
  }

  function roots() {
    return (vscode.workspace.workspaceFolders || [])
      .filter(folder => folder.uri.scheme === "file")
      .map(folder => folder.uri.fsPath);
  }

  async function browse(title) {
    const files = await vscode.window.showOpenDialog({
      title, canSelectMany: false, canSelectFiles: true, canSelectFolders: false
    });
    const file = files?.[0];
    if (!file) return;
    if (file.scheme !== "file" || !await python.executable(file.fsPath)) {
      void vscode.window.showErrorMessage("Select an executable file on the machine running U.");
      return;
    }
    return file.fsPath;
  }

  // A picker may outlive the workspace it was opened for. In particular,
  // never persist a loose-file choice to a folder added while it was open.
  function currentEnvironment(version) {
    return !disposed && vscode.workspace.isTrusted && version === environmentVersion;
  }

  async function selectInterpreter() {
    if (!vscode.workspace.isTrusted || disposed) return;
    const doc = packageDocument();
    const environment = environmentVersion;
    const current = () => currentEnvironment(environment) && doc === packageDocument();
    const selected = settings().pythonInterpreter;
    // Offer an existing selection without activating an extension, asking
    // it to discover environments or changing the user's Python settings.
    let pythonSelection;
    const extension = vscode.extensions.getExtension("ms-python.python");
    if (extension?.isActive) {
      try {
        pythonSelection = extension.exports?.environments?.getActiveEnvironmentPath?.(doc?.uri)?.path;
      } catch {
        // Older versions may not provide the environment API.
      }
    }
    const folder = doc && vscode.workspace.getWorkspaceFolder(doc.uri);
    const configured = vscode.workspace.getConfiguration("python", doc?.uri).get("defaultInterpreterPath");
    const pythonDefault = folder && typeof configured === "string"
      ? configured.replaceAll("${workspaceFolder}", () => folder.uri.fsPath) : configured;
    const choices = await python.interpreters({
      directory: doc && path.dirname(doc.uri.fsPath), roots: roots(), selected, pythonSelection, pythonDefault
    });
    if (!current()) return;
    const pick = await vscode.window.showQuickPick([
      { label: "$(search) Automatic", value: "", description: "Discover the interpreter for each file",
        detail: !selected && activeStatus?.uri === doc?.uri.toString() ? activeStatus?.interpreter : undefined },
      ...choices,
      { label: "$(folder-opened) Browse for Python…", browse: true }
    ], {
      title: "U · Select Python Interpreter",
      placeHolder: selected || activeStatus?.interpreter || "Choose the executable inside a trusted environment",
      matchOnDetail: true
    });
    if (!pick || !current()) return;
    const value = pick.browse ? await browse("Choose a Python executable") : pick.value;
    if (value !== undefined && current()) await set("python.interpreter", value);
  }

  async function selectServer() {
    if (!vscode.workspace.isTrusted || disposed) return;
    const environment = environmentVersion;
    const pick = await vscode.window.showQuickPick([
      { label: "$(search) Automatic", detail: tasks.serverPath({ get: () => "" }) },
      { label: "$(folder-opened) Browse for u-lsp…", browse: true }
    ], {
      title: "U · Select Language Server Executable",
      placeHolder: "Current server · " + tasks.serverPath(config())
    });
    if (!pick || !currentEnvironment(environment)) return;
    const value = pick.browse ? await browse("Choose the u-lsp executable") : "";
    if (value === undefined || !currentEnvironment(environment)) return;
    if (value === config().get("languageServer.path", "")) return enqueue(restart);
    await set("languageServer.path", value);
  }

  async function configurePython() {
    if (!vscode.workspace.isTrusted || disposed) return;
    const environment = environmentVersion;
    const current = settings();
    const choices = [
      { label: "Pyright (recommended)", mode: "pyright",
        detail: "Analyze Python source and type stubs without executing Python." },
      { label: "Manual inspection", mode: "inspection",
        detail: "Only inspect on request. Imports can execute Python code." },
      { label: "Automatic inspection", mode: "inspection", auto: true,
        detail: "Inspect open U files. Imports can execute Python code." },
      { label: "Off", mode: "off", detail: "Use U and .ui declarations only." }
    ];
    for (const item of choices) {
      if (item.mode === current.pythonAnalysis && !!item.auto === current.pythonAutoInspect) item.description = "Current";
    }
    const pick = await vscode.window.showQuickPick(choices, { title: "U · Configure Python IntelliSense" });
    if (!pick || pick.description || !currentEnvironment(environment)) return;
    if (pick.auto) {
      const confirm = await vscode.window.showWarningMessage(
        "Enable automatic Python inspection for this " +
          (vscode.workspace.workspaceFolders?.length ? "workspace" : "window") + "?",
        { modal: true, detail: "Python imports can run arbitrary code from your environment and source directories. Only enable this for code you trust." },
        "Enable Automatic Inspection"
      );
      if (!confirm || !currentEnvironment(environment)) return;
    }
    // Clear an old automatic opt-in before enabling manual inspection.
    if (pick.mode === "inspection") await set("python.autoInspectImports", !!pick.auto);
    if (currentEnvironment(environment) && pick.mode !== current.pythonAnalysis) await set("python.analysis", pick.mode);
  }

  async function refreshPython(options) {
    // A static quick fix can outlive a configuration change. It must
    // never become a request to run an interpreter.
    if (options?.staticOnly && !analysis.enabled()) return;
    if (settings().pythonAnalysis === "inspection") return inspectPython("");
    if (settings().pythonAnalysis === "pyright") {
      await enqueue(restart);
      if (analysis.enabled()) vscode.window.setStatusBarMessage("U · Refreshed Pyright", 2500);
    }
  }

  async function showStatus() {
    if (!vscode.workspace.isTrusted || disposed) return;
    const current = settings();
    const doc = packageDocument();
    const environment = environmentVersion;
    const uri = doc?.uri.toString();
    const version = doc?.version;
    const target = doc && tasks.sourceTarget(vscode, doc, { warn: false, allowManifest: true });
    const onManifest = manifest.isManifest(doc);
    const count = roots().length;
    const canRun = !onManifest && (doc ? !!target : count > 0);
    const canInspect = doc ? !!target : count === 1;
    const info = activeStatus?.uri === uri && activeStatus?.version === version ? activeStatus : undefined;
    const actions = [
      { label: "$(server) Select Language Server…", description: phase,
        detail: tasks.serverPath(config()), run: selectServer },
      { label: "$(debug-restart) Restart Language Server", run: () => enqueue(restart) },
      { label: "$(output) Show Language Server Log", run: () => output.show(true) },
      ...(canRun ? [{ label: "$(terminal) Start REPL",
        detail: !doc && count > 1 ? "Choose a workspace folder" : tasks.command(config()),
        run: () => tasks.startRepl(config()) }] : []),
      ...(target && !onManifest ? [{ label: "$(info) Show Project Info", detail: tasks.command(config()),
        run: () => tasks.execute("info", undefined, config()) }] : []),
      ...(target?.folder ? [
        { label: "Project packages", kind: vscode.QuickPickItemKind.Separator },
        ...(!onManifest ? [{ label: "$(file-code) Open Project Manifest", run: () => manager.run("open") }] : []),
        { label: "$(package) Add U Dependency…", run: () => manager.run("addNative") },
        { label: "$(remove) Remove U Dependency…", run: () => manager.run("removeNative") },
        { label: "$(package) Add Python Package…", run: () => manager.run("add") },
        { label: "$(sync) Sync Packages…", run: () => manager.run("sync") },
        { label: "$(remove) Remove Python Package…", run: () => manager.run("remove") }
      ] : []),
      { label: "Python IntelliSense", kind: vscode.QuickPickItemKind.Separator },
      { label: "$(terminal) Select Python Interpreter…",
        detail: info?.interpreter || current.pythonInterpreter || "Automatic discovery", run: selectInterpreter },
      { label: "$(settings-gear) Configure Python IntelliSense…",
        description: current.pythonAnalysis === "inspection"
          ? current.pythonAutoInspect ? "Automatic" : "Manual" : current.pythonAnalysis, run: configurePython },
    ];
    if (manual.size) actions.push({ label: "$(stop-circle) Cancel Python Inspections", run: () => manual.cancelAll() });
    if (analysis.enabled()) actions.push({ label: "$(refresh) Refresh Python Imports", run: refreshPython });
    if (!onManifest && current.pythonAnalysis === "inspection" && canInspect && client?.isRunning() && info?.interpreter !== null) {
      actions.push({ label: "$(search) Inspect Python Module…", run: () => inspectPython(undefined, uri) });
      if (doc) actions.push({ label: "$(refresh) Refresh Python Imports", run: () => inspectPython("", uri) });
      const modules = python.moduleGroups(info);
      const groups = [
        ["Failed", modules.failed], ["Awaiting inspection", modules.available],
        ["Inspecting", modules.pending], ["Local declarations", modules.declarations], ["Ready", modules.live]
      ];
      for (const [label, names] of groups) {
        if (!names.length) continue;
        actions.push({ label, kind: vscode.QuickPickItemKind.Separator });
        for (const module of names) {
          actions.push({ label: module, description: "Refresh metadata · may run Python",
            run: () => inspectPython(module, uri, info.version) });
          if (modules.declarations.includes(module)) {
            actions.push({ label: "Inspect " + module + " live", description: "Runs Python for dynamic members",
              run: () => inspectPython(module, uri, info.version, { live: true }) });
          }
        }
      }
    }
    const pick = await vscode.window.showQuickPick(actions, {
      title: "U · Language Tools", placeHolder: doc ? path.basename(doc.uri.fsPath) : "Choose a tool", matchOnDetail: true
    });
    if (pick && currentEnvironment(environment) && doc === packageDocument() && version === doc?.version) {
      return pick.run();
    }
  }

  const provider = {
    onDidChange: changes.event,
    async provideTextDocumentContent(uri, token) {
      if (uri.scheme === "python" && uri.authority !== "u") return;
      if (uri.scheme === "u") {
        if (!libraryDocs.bundled(uri) || !vscode.workspace.isTrusted || token.isCancellationRequested) return;
        await ensureStarted();
        uri = uri.with({ fragment: "" });
      }
      const text = await request("u/virtualDocument", { uri: uri.toString() }, token);
      if (text === null && uri.scheme === "python") {
        return "# Python metadata expired. Refresh the import, then open its definition again.\n";
      }
      if (typeof text !== "string") throw new Error("The U language server no longer has this source.");
      return text;
    }
  };

  // Offer manual actions only when the server has resolved this import
  // to Python. Local U modules and checked .ui interfaces never need execution.
  const inspectActions = {
    async provideCodeActions(doc, range, context, token) {
      if (!vscode.workspace.isTrusted || disposed || !supportsStatus() || doc !== activeSource()) return;
      if (context.only && !context.only.contains(vscode.CodeActionKind.QuickFix)) return;
      if (analysis.enabled()) {
        const missing = context.diagnostics.filter(d => d.source === "U · Pyright" && d.code === "reportMissingImports");
        if (!missing.length) return;
        const fixes = [
          ["u.selectPythonInterpreter", "Select Python Interpreter…"],
          ["u.refreshPython", "Refresh Python Imports", { staticOnly: true }]
        ];
        if (tasks.sourceTarget(vscode, doc, { warn: false })?.folder) {
          // Distribution names can differ from import names. Always ask.
          const origin = { sourceUri: doc.uri.toString(), version: doc.version };
          fixes.push(["u.syncPackages", "Sync Packages…", origin], ["u.addPythonPackage", "Add Python Package…", origin]);
        }
        return fixes.map(([command, title, argument]) => {
          const item = new vscode.CodeAction(title, vscode.CodeActionKind.QuickFix);
          item.command = { command, title };
          if (argument) item.command.arguments = [argument];
          item.diagnostics = missing;
          return item;
        });
      }
      if (settings().pythonAnalysis !== "inspection") return;
      if (range.start.line !== range.end.line) return;
      const line = doc.lineAt(range.start.line).text;
      if (!/[A-Za-z_]/.test(line)) return;
      const uri = doc.uri.toString();
      const version = doc.version;
      const environment = environmentVersion;
      let info;
      try {
        // A grouped member can be on any line. Reuse the current status to
        // avoid a round trip on each cursor movement through the file.
        info = activeStatus?.generation === generation && activeStatus.uri === uri && activeStatus.version === version
          ? activeStatus : await request("u/pythonStatus", { uri }, token);
      } catch {
        return;
      }
      if (disposed || token.isCancellationRequested || doc !== activeSource() || version !== doc.version ||
          !vscode.workspace.isTrusted || environment !== environmentVersion) return;
      const modules = python.inspectionModules(info, version, range, line);
      if (!modules.length) return;
      const declarations = new Set(python.moduleGroups(info).declarations);
      const actions = [];
      const action = (command, title, module) => {
        const item = new vscode.CodeAction(title, vscode.CodeActionKind.QuickFix);
        item.command = { command, title, arguments: [module, uri, version, Array.isArray(info.imports)] };
        actions.push(item);
      };
      for (const module of modules) {
        const title = (info.loaded.includes(module) ? "Refresh " : "Inspect ") + module + " (may run Python)";
        action("u.inspectPython", title, module);
        if (declarations.has(module)) {
          action("u.inspectPythonLive", "Inspect " + module + " live (runs Python)", module);
        }
      }
      return actions;
    }
  };

  function dispose() {
    if (disposed) return pending;
    disposed = true;
    runner.dispose();
    manager.dispose();
    ++generation;
    clearTimeout(timer);
    metadata.fire();
    return enqueue(stop);
  }

  const commands = {
    "u.showStatus": showStatus,
    "u.showOutput": () => output.show(true),
    "u.restartLanguageServer": () => enqueue(restart),
    "u.selectLanguageServer": selectServer,
    "u.selectPythonInterpreter": selectInterpreter,
    "u.configurePython": configurePython,
    "u.inspectPython": (name, uri, version, site) => inspectPython(name, uri, version, { site }),
    "u.inspectPythonLive": (name, uri, version, site) => inspectPython(name, uri, version, { live: true, site }),
    "u.cancelPythonInspection": () => manual.cancelAll(),
    "u.refreshPython": refreshPython,
    "u.openManifest": origin => manager.run("open", origin),
    "u.addDependency": origin => manager.run("addNative", origin),
    "u.removeDependency": origin => manager.run("removeNative", origin),
    "u.addPythonPackage": origin => manager.run("add", origin),
    "u.syncPackages": origin => manager.run("sync", origin),
    "u.removePythonPackage": origin => manager.run("remove", origin),
    "u.generatePythonInterface": options => tasks.execute("python-stub", options, config()),
    "u.exportPythonTypeStub": options => tasks.execute("export-pyi", options, config()),
    "u.showReferences": showReferences,
    "u.checkProject": () => tasks.execute("check", undefined, config()),
    "u.showProjectInfo": () => tasks.execute("info", undefined, config()),
    "u.startRepl": () => tasks.startRepl(config()),
    "u.runFile": () => tasks.execute("run", undefined, config()),
    "u.runSelection": () => runner.run(config()),
    "u.test": () => tasks.execute("test", undefined, config())
  };
  context.subscriptions.push(
    sources, manifests, typing, environments, installed, changes, metadata, output, status, runner, manager,
    ...analysis.subscriptions, ...manifest.register(vscode),
    ...libraryDocs.register(vscode, () => client),
    vscode.workspace.registerTextDocumentContentProvider("u", provider),
    vscode.workspace.registerTextDocumentContentProvider("python", provider),
    vscode.languages.registerCodeActionsProvider(selector, inspectActions, {
      providedCodeActionKinds: [vscode.CodeActionKind.QuickFix]
    }),
    ...Object.entries(commands).map(([id, command]) => vscode.commands.registerCommand(id, (...args) => {
      if (!disposed && vscode.workspace.isTrusted) return command(...args);
    })),
    vscode.window.onDidChangeActiveTextEditor(() => updateStatus(true)),
    vscode.workspace.onDidOpenTextDocument(doc => {
      if (sourceDocument(doc)) void ensureStarted();
    }),
    vscode.workspace.onDidChangeTextDocument(({ document, contentChanges }) => {
      if (contentChanges.length && document === activeSource()) updateStatus(false, 180);
    }),
    vscode.workspace.onDidChangeWorkspaceFolders(() => {
      if (disposed) return;
      runner.workspaceChanged();
      ++environmentVersion;
      manual.cancelAll();
      const changed = transient.size > 0;
      transient.clear();
      if (started && (changed || serverCommand !== tasks.serverPath(config()) || settings().pythonAnalysis === "pyright")) {
        void enqueue(restart);
      } else updateStatus(true);
    }),
    vscode.workspace.onDidChangeConfiguration(event => {
      if (disposed) return;
      const serverChanged = event.affectsConfiguration("u.languageServer.path");
      const environmentChanged = event.affectsConfiguration("u.python.interpreter") ||
        event.affectsConfiguration("u.python.analysis") || event.affectsConfiguration("python.analysis.extraPaths");
      if (serverChanged || environmentChanged) {
        ++environmentVersion;
        manual.cancelAll();
      }
      if (started && (serverChanged || environmentChanged)) void enqueue(restart);
      else if (event.affectsConfiguration("u.python") || event.affectsConfiguration("u.completion")) {
        if (event.affectsConfiguration("u.python.diagnostics")) analysis.refresh();
        void reconfigure();
      }
    }),
    new vscode.Disposable(() => { void dispose(); })
  );
  return {
    start: () => vscode.workspace.textDocuments.some(sourceDocument) ? ensureStarted() : updateStatus(true),
    dispose
  };
}

async function activate(context) {
  if (!vscode.workspace.isTrusted) return;
  session = createSession(context);
  await session.start();
}

async function deactivate() {
  const active = session;
  session = undefined;
  await active?.dispose();
}

module.exports = { activate, deactivate };
