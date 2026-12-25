// CLI commands run as VS Code process tasks. Passing arguments separately
// keeps spaces and shell metacharacters in project paths literal.
const fs = require("node:fs");
const path = require("node:path");
const python = require("./python");
const { isManifest } = require("./manifest");
const { contains } = python;

// Match the CLI's nearest-manifest rule. Stopping at the workspace boundary
// would mistake a nested project for a standalone file, but the CLI would
// still resolve the parent's u.toml, including for a selection or REPL.
async function projectRoot(directory, file) {
  // File-backed commands resolve a source link before looking for u.toml.
  // A not-yet-saved editor buffer can still supply its parent directory.
  const linked = file && fs.lstatSync(file, { throwIfNoEntry: false })?.isSymbolicLink();
  directory = linked ? path.dirname(await fs.promises.realpath(file)) : await fs.promises.realpath(directory);
  while (true) {
    try {
      await fs.promises.lstat(path.join(directory, "u.toml"));
      return directory;
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
    }
    const parent = path.dirname(directory);
    if (parent === directory) return undefined;
    directory = parent;
  }
}

function projectAllowed(vscode, project, folder, directory) {
  const { workspace, window } = vscode;
  if (!workspace.isTrusted) return false;
  if (!project) return true;
  // Nested workspace folders can share a project if the user also opened
  // the parent. A loose file authorizes only its own directory.
  const roots = folder ? (workspace.workspaceFolders || [])
    .filter(f => f.uri.scheme === "file").map(f => f.uri.fsPath) : [directory];
  try {
    const manifest = fs.realpathSync(path.join(project, "u.toml"));
    if (!fs.statSync(manifest).isFile()) {
      void window.showWarningMessage("U needs a regular project manifest at " + manifest);
      return false;
    }
    if (roots.some(root => {
      try {
        const base = fs.realpathSync(root);
        return contains(base, project) && contains(base, manifest);
      } catch {
        return false;
      }
    })) return true;
  } catch {
    void window.showWarningMessage("The project changed during discovery. Check u.toml and try again.");
    return false;
  }
  void window.showWarningMessage(
    "The project or its u.toml is outside the trusted workspace. Open the project folder if you trust it. " + project);
  return false;
}

function regularFile(file, root, executable = false) {
  try {
    if (!fs.statSync(file, { throwIfNoEntry: false })?.isFile()) return false;
    if (root && !contains(fs.realpathSync(root), fs.realpathSync(file))) return false;
    if (executable) fs.accessSync(file, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

const profiles = ["debug", "release"];
const binary = tool => process.platform === "win32" ? tool + ".exe" : tool;

function localTool(folder, tool) {
  if (folder?.uri.scheme !== "file") return;
  const root = folder.uri.fsPath;
  const crate = tool === "ulang" ? "u-cli" : "u-lsp";
  if (!regularFile(path.join(root, "crates", crate, "Cargo.toml"), root)) return;
  for (const profile of profiles) {
    const file = path.join(root, "target", profile, binary(tool));
    if (regularFile(file, root, true)) return file;
  }
}

function serverPath(config, vscode = require("vscode"), folder) {
  config ??= vscode.workspace.getConfiguration("u");
  const explicit = config.get("languageServer.path", "");
  if (explicit) return explicit;
  let server;
  if (vscode.workspace.isTrusted) {
    const roots = folder ? [folder] : vscode.workspace.workspaceFolders || [];
    for (const root of roots) {
      const candidate = localTool(root, "u-lsp");
      if (!candidate) continue;
      // The server is shared. Multiple compiler checkouts need a choice
      // independent of the order in which their folders were opened.
      if (server && server !== candidate) return "u-lsp";
      server = candidate;
    }
  }
  return server || "u-lsp";
}

function command(config, vscode = require("vscode"), folder) {
  const explicit = config.get("cli.path", "");
  if (explicit) return explicit;
  const name = binary("ulang");
  const selected = config.get("languageServer.path", "");
  if (selected) {
    if (!path.isAbsolute(selected)) return name;
    const adjacent = path.join(path.dirname(selected), name);
    return regularFile(adjacent, undefined, true) ? adjacent : name;
  }
  if (!vscode.workspace.isTrusted) return name;
  const doc = vscode.window.activeTextEditor?.document;
  if (!folder && doc?.languageId === "u" && doc.uri.scheme === "file") {
    folder = vscode.workspace.getWorkspaceFolder?.(doc.uri);
  } else if (!folder && vscode.workspace.workspaceFolders?.length === 1) {
    [folder] = vscode.workspace.workspaceFolders;
  }
  const server = localTool(folder, "u-lsp");
  if (server) {
    const adjacent = path.join(path.dirname(server), name);
    if (regularFile(adjacent, folder.uri.fsPath, true)) return adjacent;
  }
  // The CLI may have been built alone or under a different Cargo profile.
  return localTool(folder, "ulang") || name;
}

// A trusted window may contain a file opened from outside its folders.
// Check both the editor's folder identity and the resolved filesystem path.
function sourceTarget(vscode, doc, { warn = true, allowManifest = false } = {}) {
  const { workspace, window } = vscode;
  const file = doc.uri.fsPath;
  const folder = workspace.workspaceFolders?.length ? workspace.getWorkspaceFolder(doc.uri) : undefined;
  const current = (requireEditor = true) => {
    if (!workspace.isTrusted || doc.isClosed || (requireEditor && window.activeTextEditor?.document !== doc)) return false;
    if (doc.uri.fsPath !== file || doc.uri.scheme !== "file" ||
        (doc.languageId !== "u" && !(allowManifest && isManifest(doc)))) return false;
    if (!folder && workspace.workspaceFolders?.length) return false;
    if (folder && (folder.uri.scheme !== "file" ||
        workspace.getWorkspaceFolder(doc.uri)?.uri.fsPath !== folder.uri.fsPath)) return false;
    try {
      const target = fs.lstatSync(file, { throwIfNoEntry: false }) ? file : path.dirname(file);
      const root = fs.realpathSync(folder?.uri.fsPath || path.dirname(file));
      // A final symlink can lead back into the folder even when its parent
      // points outside. Tasks also use that parent as cwd or write beside it.
      return [target, path.dirname(file)].every(location => contains(root, fs.realpathSync(location)));
    } catch {
      return false;
    }
  };
  if (current()) return { folder, current };
  if (warn && workspace.isTrusted) {
    void window.showWarningMessage("Open a U file in a trusted workspace folder to use this command.");
  }
}

// Without a file URI the server would default to its first workspace root.
// Only let it do so when that root is unambiguous.
function inspectionTarget(vscode, doc) {
  const { workspace, window } = vscode;
  if (!workspace.isTrusted) return;
  if (doc) {
    const target = sourceTarget(vscode, doc);
    const version = doc.version;
    if (target) return () => target.current() && doc.version === version;
    return;
  }
  const roots = workspace.workspaceFolders || [];
  if (roots.length !== 1 || roots[0].uri.scheme !== "file") {
    void window.showWarningMessage("Open a U file in the folder whose Python environment you want to inspect.");
    return;
  }
  const root = roots[0].uri.fsPath;
  return () => workspace.isTrusted && workspace.workspaceFolders?.length === 1 &&
    workspace.workspaceFolders[0].uri.fsPath === root;
}

// The CLI and server share the bounded .venv search. An explicit selected
// virtual environment still takes precedence over local discovery.
function environment(config, folder, directory) {
  const interpreter = config.get("python.interpreter", "");
  const env = { ULANG_WORKSPACE_ROOT: folder?.uri.fsPath || directory };
  if (path.isAbsolute(interpreter)) {
    const root = path.dirname(path.dirname(interpreter));
    const marker = fs.statSync(path.join(root, "pyvenv.cfg"), { throwIfNoEntry: false });
    if (marker?.isFile()) {
      env.VIRTUAL_ENV = root;
      env.ULANG_PYTHON_ENV = root;
    }
  }
  return env;
}

// Launch the CLI itself in a fresh pseudoterminal. No shell command, text
// from the editor or startup script is passed to the language interpreter.
async function startRepl(config, vscode = require("vscode")) {
  if (!vscode.workspace.isTrusted) return;
  const doc = vscode.window.activeTextEditor?.document;
  let cwd, folder, current;
  if (doc?.languageId === "u" && doc.uri.scheme === "file") {
    const target = sourceTarget(vscode, doc);
    if (!target) return;
    folder = target.folder;
    current = target.current;
    cwd = path.dirname(doc.uri.fsPath);
  } else {
    const folders = (vscode.workspace.workspaceFolders || []).filter(f => f.uri.scheme === "file");
    if (!folders.length) {
      void vscode.window.showWarningMessage("Open a U file or a workspace folder to start a REPL.");
      return;
    }
    folder = folders.length === 1 ? folders[0] : await vscode.window.showWorkspaceFolderPick({
      placeHolder: "Choose a folder for the U REPL"
    });
    if (folder?.uri.scheme !== "file") return;
    cwd = folder.uri.fsPath;
    current = () => vscode.workspace.isTrusted && doc === vscode.window.activeTextEditor?.document &&
      vscode.workspace.workspaceFolders?.some(f => f.uri.scheme === "file" && f.uri.fsPath === cwd);
  }
  if (!current()) return;
  const project = await projectRoot(cwd);
  if (!current() || !projectAllowed(vscode, project, folder, cwd)) return;
  vscode.window.createTerminal({
    name: "U REPL",
    shellPath: command(config, vscode, folder),
    shellArgs: ["repl"],
    cwd,
    env: environment(config, folder, cwd),
    isTransient: true
  }).show();
}

function validateModule(name) {
  if (!python.validModule(name)) {
    return "Enter a module name using letters, digits, underscores and dots.";
  }
}

async function generation(cwd, config, options, current, vscode) {
  const source = options?.source ?? (await vscode.window.showQuickPick([
    { label: "Read local declarations", source: "static",
      description: "Parse .pyi or .py files without importing the module.",
      detail: "Look under " + cwd + ". Missing or invalid declarations stop generation." },
    { label: "Import a trusted module", source: "live",
      description: "Runs Python code, including module initialization.",
      detail: "Use the selected Python environment and " + cwd + "." }
  ], { title: "Generate a Python interface", placeHolder: "Choose where to get the declarations" }))?.source;
  if (source === undefined || !current()) return;
  if (source !== "static" && source !== "live") throw new Error("Choose local declarations or a live import.");
  const local = source === "static";
  const input = typeof options?.module === "string" ? options.module : await vscode.window.showInputBox({
    title: local ? "Read local Python declarations" : "Import a trusted Python module",
    prompt: local ? "Enter the dotted module name relative to " + cwd + ". The module will not be imported."
      : "This runs Python code from the selected environment and source directory.",
    placeHolder: local ? "tools.model" : "collections",
    validateInput: value => validateModule(value.trim())
  });
  if (input === undefined || !current()) return;
  const module = input.trim();
  const invalid = validateModule(module);
  if (invalid) throw new Error(invalid);
  const parts = module.split(".");
  const relative = path.join(...parts) + ".ui";
  const target = path.join(cwd, relative);
  const exists = stubExists(target);
  const choices = [
    { label: "Print interface in the terminal", mode: "preview",
      description: exists ? relative + " already exists and will be preserved." : "Leave files unchanged." }
  ];
  if (!exists) choices.unshift({ label: "Create " + relative, mode: "create", description: target });
  const mode = options?.mode || (await vscode.window.showQuickPick(choices, {
    title: local ? "Generate from local declarations for " + module : "Import " + module + " and generate a U interface",
    placeHolder: "Choose where to view the generated declarations"
  }))?.mode;
  if (!mode || !current()) return;
  const args = ["python-stub", module, "--timeout", String(config.get("python.inspectionTimeout", 60))];
  if (local) args.push("--static");
  const interpreter = config.get("python.interpreter", "");
  if (interpreter) args.push("--interpreter", interpreter);
  if (mode === "preview") return { args };
  if (mode !== "create") throw new Error("Choose create or preview.");
  // A dotted module can require new directories. Do not write through a
  // directory link or replace a file that appeared while the picker was open.
  let parent = cwd;
  for (const component of parts.slice(0, -1)) {
    parent = path.join(parent, component);
    if (!current()) return;
    const entry = fs.lstatSync(parent, { throwIfNoEntry: false });
    if (!entry) await fs.promises.mkdir(parent);
    else if (!entry.isDirectory()) throw new Error("Expected a directory without links at " + parent);
  }
  if (exists || stubExists(target)) throw new Error("Refusing to replace " + target);
  args.push("--output", target);
  return { args, target };
}

// The key passed to ulang.imports must be a single Python identifier.
// Validate it without starting Python or accepting an arbitrary output path.
const reserved = new Set((
  "False None True and as assert async await break class continue def del elif else except finally " +
  "for from global if import in is lambda nonlocal not or pass raise return try while with yield __debug__"
).split(" "));

function stubNameError(name) {
  if (typeof name !== "string" || !/^[_\p{XID_Start}]\p{XID_Continue}*$/u.test(name) ||
      /[\u200c\u200d]/u.test(name) || name.normalize("NFKC") !== name || reserved.has(name)) {
    return "Enter a single Python module name without a directory, dots or the .pyi extension.";
  }
  if (process.platform === "win32" && /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])$/i.test(name)) {
    return "Choose a module name that can be used as a filename on Windows.";
  }
}

function stubExists(file) {
  // Include dangling links. The CLI also publishes with no-clobber semantics.
  return fs.lstatSync(file, { throwIfNoEntry: false }) !== undefined;
}

async function typeStub(doc, options, current, vscode) {
  const file = doc.uri.fsPath;
  const mode = options?.mode ?? (await vscode.window.showQuickPick([
    { label: "Print Python stub in the terminal", mode: "preview" },
    { label: "Create a .pyi file…", description: path.dirname(file), mode: "create" }
  ], {
    title: "Export Python types from " + path.basename(file),
    placeHolder: doc.isDirty ? "Save this file and check its public declarations" :
      "Check public declarations without running U or importing Python"
  }))?.mode;
  if (mode === undefined || !current()) return;
  const args = ["export-pyi", file];
  if (mode === "preview") return { args };
  if (mode !== "create") throw new Error("Choose create or preview.");
  const output = name => path.join(path.dirname(file), name + ".pyi");
  const validateInput = name => {
    const invalid = stubNameError(name);
    if (invalid) return invalid;
    const target = output(name);
    try {
      if (stubExists(target)) return "Refusing to replace " + target;
    } catch (error) {
      return error.message;
    }
  };
  const stem = path.basename(file, ".u");
  const name = options?.module ?? await vscode.window.showInputBox({
    title: "Create a Python type stub",
    prompt: "Use the module name from ulang.imports. The stub will be saved beside " + path.basename(file) + ".",
    value: stubNameError(stem) ? "" : stem,
    placeHolder: "local_model", validateInput
  });
  if (name === undefined || !current()) return;
  const error = validateInput(name);
  if (error) throw new Error(error);
  const target = output(name);
  args.push("--output", target);
  return { args, target };
}

async function execute(action, options, overrides, vscode = require("vscode")) {
  if (!vscode.workspace.isTrusted) return;
  const doc = vscode.window.activeTextEditor?.document;
  const file = doc?.languageId === "u" && doc.uri.scheme === "file" ? doc.uri.fsPath : undefined;
  const info = action === "info";
  if (!file || (!info && action !== "check" && !file.endsWith(".u"))) {
    void vscode.window.showWarningMessage("Open a U source file to use this command.");
    return;
  }
  const target = sourceTarget(vscode, doc);
  if (!target) return;
  const { folder, current } = target;
  const generate = action === "python-stub";
  const exporting = action === "export-pyi";
  const directory = path.dirname(file);
  let stub;
  if ((generate || exporting) && options?.scheme && (options.scheme !== "file" || options.fsPath !== file)) return;
  if (exporting) {
    const version = doc.version;
    const valid = () => current() && doc.version === version;
    stub = await typeStub(doc, options, valid, vscode);
    if (!stub || !valid()) return;
  }
  const needsSave = !generate && !info;
  if (needsSave && doc.isDirty && (!await doc.save() || !current())) return;
  const version = doc.version;
  const config = overrides || vscode.workspace.getConfiguration("u", doc.uri);
  const project = generate ? undefined : await projectRoot(directory, file);
  const fullProject = folder && project && (action === "check" || action === "test");
  const cwd = exporting ? directory : project || directory;
  if (generate) {
    const valid = () => current() && doc.version === version && doc.uri.fsPath === file;
    stub = await generation(cwd, config, options, valid, vscode);
    if (!stub || !valid()) return;
  }
  if (!current()) return;
  if (doc.version !== version || (needsSave && doc.isDirty)) {
    void vscode.window.showWarningMessage("The active file changed. Save your edits and run the command again.");
    return;
  }
  if (!projectAllowed(vscode, project, folder, directory)) return;
  if (exporting && stub.target && stubExists(stub.target)) throw new Error("Refusing to replace " + stub.target);
  const args = stub?.args || (fullProject ? [action] : [action, file]);
  if (action === "check") args.push("--short");
  const env = exporting ? {} : environment(config, folder, directory);
  const name = action + " " + (generate ? args[1] : path.basename(fullProject ? project : file));
  const task = new vscode.Task(
    { type: "u", command: action, file },
    folder || vscode.TaskScope.Workspace,
    name, "U",
    new vscode.ProcessExecution(command(config, vscode, folder), args, { cwd, env }),
    action === "check" ? ["$u-check"] : []
  );
  if (action === "test") task.group = vscode.TaskGroup.Test;
  else if (action === "check") task.group = vscode.TaskGroup.Build;
  task.presentationOptions = { reveal: vscode.TaskRevealKind.Always, clear: true };
  const execution = await vscode.tasks.executeTask(task);
  if (stub?.target) {
    const listener = vscode.tasks.onDidEndTaskProcess(event => {
      if (event.execution !== execution) return;
      listener.dispose();
      if (event.exitCode !== 0 || !current() || doc.version !== version || doc.uri.fsPath !== file) return;
      if (exporting && doc.isDirty) return;
      // Never follow a link swapped in after the process finished.
      try {
        if (!fs.lstatSync(stub.target, { throwIfNoEntry: false })?.isFile() ||
            !contains(fs.realpathSync(cwd), fs.realpathSync(stub.target))) return;
      } catch (error) {
        void vscode.window.showErrorMessage(error.message);
        return;
      }
      void vscode.window.showTextDocument(vscode.Uri.file(stub.target), { preview: true, preserveFocus: true })
        .then(undefined, error => vscode.window.showErrorMessage(error.message));
    });
  }
}

module.exports = {
  execute, startRepl, serverPath, command, inspectionTarget, sourceTarget, environment,
  projectRoot, projectAllowed
};
