// Project package changes always run through ulang. A missing Python module
// is a hint for the user, never a source of distribution names or arguments.
const fs = require("node:fs");
const path = require("node:path");
const tasks = require("./tasks");
const { isManifest } = require("./manifest");

const titles = {
  add: "Add Python Package",
  remove: "Remove Python Package",
  addNative: "Add U Dependency",
  removeNative: "Remove U Dependency",
  open: "Open Project Manifest",
  sync: "Sync Packages"
};
const distribution = /^[a-z0-9](?:[a-z0-9._-]*[a-z0-9])?$/i;

function inputError(action, text) {
  const error = action === "remove"
    ? "Enter one Python distribution name, such as scikit-learn."
    : "Enter one distribution, optionally with extras or versions, such as requests[socks]>=2.32. Use the CLI for other sources.";
  if (typeof text !== "string" || text.length > 512 || /[\x00-\x1f\x7f]/.test(text)) return error;
  const value = text.trim();
  if (distribution.test(value)) return;
  if (action !== "add") return error;
  const match = /^([a-z0-9._-]+)(?:\[([a-z0-9._, -]+)\])?(.*)$/i.exec(value);
  if (!match || !distribution.test(match[1])) return error;
  const [, , extras, versions] = match;
  if (extras && !extras.split(",").every(name => distribution.test(name.trim()))) return error;
  if (/^@[\^~]?v?\d+(?:\.\d+){0,2}$/.test(versions)) return;
  const specifier = /^(?:==|!=|<=|>=|~=|<|>) *v?\d[a-z0-9!+_.-]*(?:\.\*)?$/i;
  if (versions && !versions.split(",").every(v => specifier.test(v.trim()))) return error;
}

function nativeError(add, text) {
  const error = add ? "Enter one U package, such as math or math@^1." : "Enter one U dependency name.";
  if (typeof text !== "string" || text.length > 512 || /[\x00-\x1f\x7f]/.test(text)) return error;
  const match = /^([a-z][a-z0-9_-]*)(?:@(.+))?$/.exec(text.trim());
  if (!match) return error;
  const version = /^(?:\*|(?:\^|~|>=|<=|>|<|=)? *\d+(?:\.(?:\d+|[xX*])){0,2}(?:-[a-zA-Z0-9.-]+)?(?:\+[a-zA-Z0-9.-]+)?)$/;
  if (match[2] && !(add && match[2].split(",").every(part => version.test(part.trim())))) return error;
}

function gitError(text) {
  const error = "Enter a trusted HTTPS or SSH Git URL without passwords, tokens, query parameters or fragments.";
  if (typeof text !== "string" || text.length > 2048 || /[\s\\?#\x00-\x1f\x7f]/.test(text)) return error;
  if (/^git@[a-zA-Z0-9.-]+:[a-zA-Z0-9._/-]+$/.test(text)) return;
  if (!/^(?:https|ssh):\/\//.test(text)) return error;
  try {
    const url = new URL(text);
    if (!url.hostname || url.pathname.length < 2 || url.password ||
        (url.username && (url.protocol !== "ssh:" || !/^[a-zA-Z0-9_.-]+$/.test(url.username)))) return error;
  } catch {
    return error;
  }
}

async function nativeArguments(vscode, action, root, folder, current) {
  const add = action === "addNative";
  const title = "U: " + titles[action];
  const source = add ? await vscode.window.showQuickPick([
    { label: "Registry", source: "registry", description: "Package name and optional version requirement" },
    { label: "Local folder", source: "path", description: "A package in a trusted workspace folder" },
    { label: "Git", source: "git", description: "A trusted HTTPS or SSH repository" }
  ], { title, placeHolder: "Choose a U dependency source for " + root }) : { source: "registry" };
  if (!source || !current()) return;
  let dependency, value, option;
  if (source.source === "path") {
    const [uri] = await vscode.window.showOpenDialog({
      title: "Select a U package folder containing u.toml", defaultUri: vscode.Uri.file(root),
      canSelectMany: false, canSelectFiles: false, canSelectFolders: true
    }) || [];
    if (uri?.scheme !== "file" || !current()) return;
    dependency = fs.realpathSync(uri.fsPath);
    if (dependency === root) throw new Error("Select a different U package.");
    if (!tasks.projectAllowed(vscode, dependency, folder, root)) return;
    value = path.relative(root, dependency);
    if (value.startsWith("-")) value = "." + path.sep + value;
    option = "--path";
  } else {
    const git = source.source === "git";
    const validateInput = git ? gitError : text => nativeError(add, text);
    const result = await vscode.window.showInputBox({
      title, prompt: git ? "Enter a trusted Git repository URL." :
        add ? "Enter the U registry package and optional version requirement." : "Enter the local dependency name.",
      placeHolder: git ? "https://example.org/library.git" : add ? "math@^1" : "math",
      validateInput
    });
    if (result === undefined || !current()) return;
    const invalid = validateInput(result);
    if (invalid) throw new Error(invalid);
    value = result.trim();
    option = git ? "--git" : "--native";
  }
  const group = await vscode.window.showWarningMessage(titles[action] + " “" + value + "” in " + root + "?", {
    modal: true,
    detail: "Choose the section to update in u.toml. Sync can download dependencies and run Python package build code."
  }, "dependencies", "dev-dependencies");
  if (!current() || !["dependencies", "dev-dependencies"].includes(group)) return;
  if (dependency && !tasks.projectAllowed(vscode, dependency, folder, root)) return;
  return [add ? "add" : "remove", option, value, ...(group === "dev-dependencies" ? ["--dev"] : [])];
}

async function argumentsFor(vscode, action, root, folder, current) {
  if (action === "addNative" || action === "removeNative") {
    return nativeArguments(vscode, action, root, folder, current);
  }
  const title = titles[action];
  const risk = "This can download packages and run build code.";
  if (action === "sync") {
    const choice = await vscode.window.showWarningMessage("Sync packages in " + root + "?", {
      modal: true,
      detail: "Update the project locks and .venv. Sync can remove unneeded packages from managed environments. " + risk
    }, title);
    if (choice === title) return ["sync"];
    return;
  }
  const value = await vscode.window.showInputBox({
    title: "U: " + title,
    prompt: "Enter a trusted distribution name for " + root + ". This updates dependencies and .venv. " + risk,
    placeHolder: action === "add" ? "requests[socks]>=2.32" : "requests",
    validateInput: text => inputError(action, text)
  });
  if (value === undefined) return;
  const invalid = inputError(action, value);
  if (invalid) throw new Error(invalid);
  // A distribution can share its name with a native U dependency.
  return [action, "--python-only", value.trim()];
}

// Avoid overwriting unsaved edits or handing the CLI linked package files.
// Links to the Python executable inside a virtual environment are normal.
function checkFiles(vscode, root) {
  const directories = [".u", ".venv"];
  const names = [...directories, "u.toml", "u.lock", "pyproject.toml", "uv.lock", ".u/installed",
    ".venv/pyvenv.cfg", ".venv/.ulang-updated", ".venv/.ulang-managed"];
  for (const name of names) {
    const file = path.join(root, name);
    const stat = fs.lstatSync(file, { throwIfNoEntry: false });
    const directory = directories.includes(name);
    if (stat && !(directory ? stat.isDirectory() : stat.isFile())) {
      throw new Error("Check the project path before modifying packages. Expected a regular " +
        (directory ? "directory" : "file") + " at " + file);
    }
  }
  for (const doc of vscode.workspace.textDocuments) {
    if (!doc.isDirty || doc.uri.scheme !== "file" || !names.some(name => path.basename(name) === path.basename(doc.uri.fsPath))) continue;
    const file = path.join(fs.realpathSync(path.dirname(doc.uri.fsPath)), path.basename(doc.uri.fsPath));
    if (names.some(name => path.join(root, name) === file)) {
      throw new Error("Save your changes to " + doc.uri.fsPath + " before modifying packages.");
    }
  }
}

function createManager(vscode, { config, refresh, selectInterpreter }) {
  const active = new Map();
  let disposed = false;

  async function finished(root, folder) {
    const trusted = () => !disposed && vscode.workspace.isTrusted &&
      vscode.workspace.workspaceFolders?.some(f => f.uri.scheme === "file" && f.uri.fsPath === folder.uri.fsPath);
    if (!trusted()) return;
    await refresh();
    if (!trusted()) return;
    const target = path.join(root, ".venv");
    const selected = config().get("python.interpreter", "");
    // Keep the prefix of a venv even if its python links to a shared base.
    const marker = path.join(target, "pyvenv.cfg");
    if (selected && fs.statSync(marker, { throwIfNoEntry: false })?.isFile() &&
        path.relative(target, path.dirname(path.dirname(selected))) !== "") {
      const label = "Select Python Interpreter…";
      const choice = await vscode.window.showInformationMessage(
        "U updated " + target + ". Your selected Python interpreter is still " + selected + ".", label);
      if (choice === label && trusted()) await selectInterpreter();
    } else {
      vscode.window.setStatusBarMessage("U · Synced packages in " + root, 3500);
    }
  }

  async function launch(task, root, folder) {
    // Very short processes can finish before executeTask resolves. Match the
    // exact TaskExecution, including for parallel tasks in different folders.
    let execution;
    const early = [];
    const done = event => {
      if (!execution) return early.push(event);
      if (event.execution !== execution || active.get(root) !== dispose) return;
      dispose();
      if (event.exitCode === 0) {
        void finished(root, folder).catch(error => vscode.window.showErrorMessage(error.message));
      }
    };
    const processEnd = vscode.tasks.onDidEndTaskProcess(done);
    const taskEnd = vscode.tasks.onDidEndTask(done); // Also clean up tasks cancelled before startup.
    const dispose = () => {
      processEnd.dispose();
      taskEnd.dispose();
      active.delete(root);
    };
    active.set(root, dispose);
    try {
      execution = await vscode.tasks.executeTask(task);
      for (const event of early) done(event);
    } catch (error) {
      dispose();
      throw error;
    }
  }

  async function run(action, origin) {
    if (disposed || !vscode.workspace.isTrusted || !Object.hasOwn(titles, action)) return;
    const doc = vscode.window.activeTextEditor?.document;
    const target = doc && tasks.sourceTarget(vscode, doc, { warn: false, allowManifest: true });
    if (!target?.folder) {
      void vscode.window.showWarningMessage("Open a U file or u.toml in a trusted project folder to manage packages.");
      return;
    }
    const { folder } = target;
    const version = doc.version;
    // An editor title menu can pass a URI from a previously active tab.
    if (origin?.scheme && (origin.scheme !== "file" || origin.fsPath !== doc.uri.fsPath)) return;
    if (origin?.sourceUri && (origin.sourceUri !== doc.uri.toString() || origin.version !== version)) return;
    const file = doc.uri.fsPath;
    if (isManifest(doc) && !fs.lstatSync(file, { throwIfNoEntry: false })?.isFile()) {
      throw new Error("Save u.toml as a regular file before managing packages.");
    }
    const directory = path.dirname(file);
    const current = () => !disposed && target.current() && doc.version === version;
    const discover = () => tasks.projectRoot(directory, file);
    const root = await discover();
    if (!current()) return;
    if (!root) {
      void vscode.window.showWarningMessage(
        "U needs u.toml. Run ‘ulang init --bare’ in your project folder, or use ‘ulang run --with PACKAGE FILE.u’ for a one-off run.");
      return;
    }
    if (action === "open") {
      if (tasks.projectAllowed(vscode, root, folder, directory)) {
        await vscode.window.showTextDocument(vscode.Uri.file(path.join(root, "u.toml")));
      }
      return;
    }
    const available = () => {
      if (!current() || !tasks.projectAllowed(vscode, root, folder, directory)) return false;
      if (active.has(root)) {
        void vscode.window.showWarningMessage("A package task is already running in " + root);
        return false;
      }
      checkFiles(vscode, root);
      return true;
    };
    if (!available()) return;
    const command = tasks.command(config(), vscode, folder);
    const args = await argumentsFor(vscode, action, root, folder, current);
    if (!args || !current() || await discover() !== root || !available() ||
        tasks.command(config(), vscode, folder) !== command) return;
    // Package management targets the project's .venv regardless of the
    // interpreter chosen for other U commands. Never invoke a shell.
    const task = new vscode.Task(
      { type: "u", command: action, project: root }, folder, titles[action] + " · " + path.basename(root), "U",
      new vscode.ProcessExecution(command, args, { cwd: root }), []
    );
    task.presentationOptions = { reveal: vscode.TaskRevealKind.Always, clear: true };
    await launch(task, root, folder);
  }

  function dispose() {
    disposed = true;
    for (const cleanup of active.values()) cleanup();
  }
  return { run, dispose };
}

module.exports = { createManager, inputError, nativeError, gitError };
