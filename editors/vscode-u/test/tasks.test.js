const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const tasks = require("../tasks");
const manifest = require("../package.json");

function fixture() {
  const terminals = [];
  const window = {
    createTerminal(options) {
      terminals.push(options);
      return { show() { window.shown = true; } };
    },
    showWarningMessage(message) { window.warning = message; }
  };
  const workspace = { isTrusted: true, workspaceFolders: [] };
  const settings = { "cli.path": path.resolve("tools with spaces", "ulang") };
  const config = { get: (name, fallback) => settings[name] ?? fallback };
  return { api: { workspace, window }, config, settings, terminals };
}

test("REPL launch uses a literal process, sibling directory and selected venv without saving", async t => {
  const { api, config, settings, terminals } = fixture();
  assert.ok(manifest.contributes.commands.some(c => c.command === "u.startRepl"));
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "u repl "));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  fs.writeFileSync(path.join(dir, "pyvenv.cfg"), "");
  settings["python.interpreter"] = path.join(dir, "bin", "python");
  const cwd = path.join(dir, "project & extra");
  fs.mkdirSync(cwd);
  api.window.activeTextEditor = {
    document: { languageId: "u", uri: { scheme: "file", fsPath: path.join(cwd, "data.ui") }, isDirty: true }
  };
  await tasks.startRepl(config, api);
  assert.equal(api.window.shown, true);
  assert.deepEqual(terminals, [{
    name: "U REPL", shellPath: settings["cli.path"], shellArgs: ["repl"], cwd,
    env: { VIRTUAL_ENV: dir, ULANG_PYTHON_ENV: dir, ULANG_WORKSPACE_ROOT: cwd }, isTransient: true
  }]);
});

test("the REPL checks trust before launch and again after picking a workspace", async t => {
  const { api, config, terminals, folders } = workspaceFixture(t);
  api.window.activeTextEditor = undefined;
  api.workspace.isTrusted = false;
  await tasks.startRepl(config, api);
  assert.deepEqual(terminals, []);
  api.workspace.isTrusted = true;
  api.window.showWorkspaceFolderPick = async () => {
    api.workspace.isTrusted = false;
    return folders[0];
  };
  await tasks.startRepl(config, api);
  assert.deepEqual(terminals, []);
  api.workspace.isTrusted = true;
  api.window.showWorkspaceFolderPick = async () => undefined;
  await tasks.startRepl(config, api);
  assert.deepEqual(terminals, []);
  api.window.showWorkspaceFolderPick = async () => folders[1];
  await tasks.startRepl(config, api);
  assert.equal(terminals[0].cwd, folders[1].uri.fsPath);
});

test("a REPL needs a filesystem location and falls back to a single local workspace", async t => {
  const { api, config, terminals, folders } = workspaceFixture(t);
  api.workspace.workspaceFolders = [];
  api.window.activeTextEditor = { document: { languageId: "u", uri: { scheme: "untitled" } } };
  await tasks.startRepl(config, api);
  assert.match(api.window.warning, /workspace folder/);
  assert.deepEqual(terminals, []);
  api.workspace.workspaceFolders.push(folders[0]);
  await tasks.startRepl(config, api);
  assert.equal(terminals[0].cwd, folders[0].uri.fsPath);
});

test("the REPL ignores directories named pyvenv.cfg when propagating the interpreter", async t => {
  const { api, config, settings, terminals } = fixture();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "u-config "));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  fs.mkdirSync(path.join(dir, "pyvenv.cfg"));
  settings["python.interpreter"] = path.join(dir, "bin", "python");
  api.workspace.workspaceFolders.push({ uri: { scheme: "file", fsPath: dir } });
  await tasks.startRepl(config, api);
  assert.deepEqual(terminals[0].env, { ULANG_WORKSPACE_ROOT: dir });
});

function workspaceFixture(t) {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "u folders "));
  t.after(() => fs.rmSync(base, { recursive: true, force: true }));
  const result = fixture();
  const { api, settings } = result;
  delete settings["cli.path"];
  const folders = ["first", "second", "outside"].map(name => {
    const fsPath = path.join(base, name);
    fs.mkdirSync(fsPath);
    return { uri: { scheme: "file", fsPath } };
  });
  const docs = folders.map(folder => ({
    uri: { scheme: "file", fsPath: path.join(folder.uri.fsPath, "script.u") }, languageId: "u", version: 1
  }));
  api.workspace.workspaceFolders = folders.slice(0, 2);
  api.workspace.getWorkspaceFolder = uri => api.workspace.workspaceFolders.find(f =>
    uri.fsPath.startsWith(f.uri.fsPath + path.sep));
  const launches = [];
  api.tasks = { executeTask(task) { launches.push(task); } };
  api.Task = class {
    constructor(_definition, folder, _name, _source, execution) { Object.assign(this, { folder, execution }); }
  };
  api.TaskScope = { Workspace: "workspace" };
  api.TaskGroup = { Build: "build", Test: "test" };
  api.TaskRevealKind = { Always: true };
  api.ProcessExecution = class {
    constructor(file, args, options) { Object.assign(this, { file, args, options }); }
  };
  api.window.activeTextEditor = { document: docs[1] };
  return { ...result, folders, docs, launches };
}

test("Python inspection requires an unambiguous target and ignores edited or switched buffers", t => {
  const { api, folders, docs } = workspaceFixture(t);
  assert.equal(tasks.inspectionTarget(api), undefined);
  assert.match(api.window.warning, /Open a U file/);
  const current = tasks.inspectionTarget(api, docs[1]);
  assert.ok(current());
  docs[1].version++;
  assert.equal(current(), false);
  const fresh = tasks.inspectionTarget(api, docs[1]);
  api.window.activeTextEditor = { document: docs[0] };
  assert.equal(fresh(), false);
  api.workspace.workspaceFolders = [folders[0]];
  const single = tasks.inspectionTarget(api);
  assert.ok(single());
  api.workspace.workspaceFolders = [folders[1]];
  assert.equal(single(), false);
});

test("an outside file cannot start a REPL, import Python or launch a workspace task", async t => {
  const { api, config, docs, terminals, launches } = workspaceFixture(t);
  const outside = docs[2];
  api.window.activeTextEditor = { document: outside };
  assert.equal(tasks.inspectionTarget(api, outside), undefined);
  await tasks.startRepl(config, api);
  await tasks.execute("run", undefined, config, api);
  assert.deepEqual(terminals, []);
  assert.deepEqual(launches, []);
  if (process.platform !== "win32") {
    fs.writeFileSync(outside.uri.fsPath, "print(1)");
    fs.symlinkSync(outside.uri.fsPath, docs[1].uri.fsPath);
    api.window.activeTextEditor = { document: docs[1] };
    await tasks.startRepl(config, api);
    assert.deepEqual(terminals, []);
  }
});

test("a removed folder or switched editor invalidates pending saves and folder picks", async t => {
  const { api, config, docs, folders, terminals, launches } = workspaceFixture(t);
  const doc = docs[1];
  doc.isDirty = true;
  doc.save = async () => { api.workspace.workspaceFolders = [folders[0]]; return true; };
  await tasks.execute("run", undefined, config, api);
  api.workspace.workspaceFolders = folders.slice(0, 2);
  doc.save = async () => { api.window.activeTextEditor = { document: docs[0] }; return true; };
  await tasks.execute("run", undefined, config, api);
  assert.deepEqual(launches, []);
  api.window.activeTextEditor = undefined;
  api.window.showWorkspaceFolderPick = async () => {
    api.workspace.workspaceFolders = [folders[0]];
    return folders[1];
  };
  await tasks.startRepl(config, api);
  assert.deepEqual(terminals, []);
});

test("project discovery respects nested folders and explicit parent workspace roots", async t => {
  const { api, config, folders, docs, launches, terminals } = workspaceFixture(t);
  const parent = path.dirname(folders[1].uri.fsPath);
  fs.writeFileSync(path.join(parent, "u.toml"), '[package]\nname = "suite"\n');
  for (const action of ["test", "check", "run", "info", "export-pyi"]) {
    await tasks.execute(action, { mode: "preview" }, config, api);
  }
  await tasks.startRepl(config, api);
  assert.match(api.window.warning, /outside the trusted workspace/);
  assert.deepEqual(launches, []);
  assert.deepEqual(terminals, []);
  api.workspace.workspaceFolders.push({ uri: { scheme: "file", fsPath: parent } });
  await tasks.execute("test", undefined, config, api);
  await tasks.execute("check", undefined, config, api);
  await tasks.execute("run", undefined, config, api);
  assert.deepEqual(launches.map(t => t.execution.args), [
    ["test"], ["check", "--short"], ["run", docs[1].uri.fsPath]
  ]);
  for (const task of launches) assert.equal(task.execution.options.cwd, fs.realpathSync(parent));
  await tasks.startRepl(config, api);
  assert.equal(terminals[0].cwd, folders[1].uri.fsPath);
});

test("a loose script stays a single-file task and never selects a parent test suite", async t => {
  const { api, config, folders, docs, launches } = workspaceFixture(t);
  api.workspace.workspaceFolders = [];
  const dir = folders[1].uri.fsPath;
  fs.writeFileSync(path.join(path.dirname(dir), "u.toml"), '[package]\nname = "parent"\n');
  await tasks.execute("test", undefined, config, api);
  assert.deepEqual(launches, []);
  fs.writeFileSync(path.join(dir, "u.toml"), '[package]\nname = "local"\n');
  await tasks.execute("test", undefined, config, api);
  await tasks.execute("check", undefined, config, api);
  assert.deepEqual(launches.map(t => t.execution.args), [
    ["test", docs[1].uri.fsPath], ["check", docs[1].uri.fsPath, "--short"]
  ]);
});

test("a linked project manifest must stay inside the workspace", { skip: process.platform === "win32" }, async t => {
  const { api, config, folders, launches, terminals } = workspaceFixture(t);
  const manifest = path.join(folders[2].uri.fsPath, "u.toml");
  fs.writeFileSync(manifest, '[package]\nname = "elsewhere"\n');
  fs.symlinkSync(manifest, path.join(folders[1].uri.fsPath, "u.toml"));
  await tasks.execute("test", undefined, config, api);
  await tasks.startRepl(config, api);
  assert.match(api.window.warning, /outside the trusted workspace/);
  assert.deepEqual(launches, []);
  assert.deepEqual(terminals, []);
});

test("a linked source uses the same project as its real file", { skip: process.platform === "win32" }, async t => {
  const { api, config, folders, docs, launches } = workspaceFixture(t);
  const root = folders[1].uri.fsPath;
  const actual = path.join(root, "actual.u");
  const sub = path.join(root, "sub");
  fs.mkdirSync(sub);
  fs.writeFileSync(actual, "print(42)");
  fs.writeFileSync(path.join(sub, "u.toml"), '[package]\nname = "nested"\n');
  fs.writeFileSync(path.join(path.dirname(root), "u.toml"), '[package]\nname = "outside"\n');
  docs[1].uri.fsPath = path.join(sub, "script.u");
  fs.symlinkSync(actual, docs[1].uri.fsPath);
  await tasks.execute("run", undefined, config, api);
  assert.match(api.window.warning, /outside the trusted workspace/);
  assert.deepEqual(launches, []);
});

test("the status menu can check an outside file without interrupting the user", t => {
  const { api, docs } = workspaceFixture(t);
  api.window.activeTextEditor.document = docs[2];
  assert.equal(tasks.sourceTarget(api, docs[2], { warn: false }), undefined);
  assert.equal(api.window.warning, undefined);
  assert.equal(tasks.sourceTarget(api, docs[2]), undefined);
  assert.match(api.window.warning, /trusted workspace/);
});

test("saved-file commands recheck the path, version and save state after looking up the project", async t => {
  const { api, config, docs, launches } = workspaceFixture(t);
  const doc = docs[1];
  for (const action of ["run", "check", "test"]) {
    const pending = tasks.execute(action, undefined, config, api);
    ++doc.version;
    await pending;
    assert.match(api.window.warning, /active file changed/);
    const renamed = tasks.execute(action, undefined, config, api);
    doc.uri.fsPath += ".new.u";
    await renamed;
    doc.isDirty = true;
    doc.save = async () => true; // A newer edit is still unsaved.
    await tasks.execute(action, undefined, config, api);
    doc.isDirty = false;
  }
  assert.deepEqual(launches, []);
  doc.isDirty = true;
  doc.save = async () => { ++doc.version; doc.isDirty = false; return true; };
  await tasks.execute("run", undefined, config, api);
  assert.equal(launches.length, 1, "format-on-save should still run the new saved version");
});

test("automatic task tools stay with the active folder and two checkouts never depend on order", async t => {
  const { api, config, docs, folders, terminals, launches, settings } = workspaceFixture(t);
  const suffix = process.platform === "win32" ? ".exe" : "";
  function checkout(folder) {
    const root = folder.uri.fsPath;
    const server = path.join(root, "target", "debug", "u-lsp" + suffix);
    const cli = path.join(root, "target", "debug", "ulang" + suffix);
    for (const file of [path.join(root, "crates", "u-lsp", "Cargo.toml"), server, cli]) {
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, "", { mode: 0o700 });
    }
    return { server, cli };
  }
  const first = checkout(folders[0]);
  assert.equal(tasks.serverPath(config, api), first.server);
  assert.equal(tasks.command(config, api), "ulang" + suffix);
  const second = checkout(folders[1]);
  for (let i = 0; i < 2; i++) {
    assert.equal(tasks.serverPath(config, api), "u-lsp");
    assert.equal(tasks.command(config, api), second.cli);
    api.workspace.workspaceFolders.reverse();
  }
  await tasks.startRepl(config, api);
  assert.equal(terminals[0].shellPath, second.cli);
  assert.equal(terminals[0].cwd, folders[1].uri.fsPath);
  await tasks.execute("run", undefined, config, api);
  assert.equal(launches[0].execution.file, second.cli);
  assert.equal(launches[0].execution.options.env.ULANG_WORKSPACE_ROOT, folders[1].uri.fsPath);
  assert.equal(launches[0].folder, folders[1]);
  assert.deepEqual(launches[0].execution.args, ["run", docs[1].uri.fsPath]);
  settings["languageServer.path"] = first.server;
  assert.equal(tasks.command(config, api), first.cli);
  settings["cli.path"] = second.cli;
  assert.equal(tasks.command(config, api), second.cli);
});

test("automatic CLI discovery handles separate builds and favors a matching Cargo profile", t => {
  const { api, config, folders } = workspaceFixture(t);
  const dir = folders[1].uri.fsPath;
  const suffix = process.platform === "win32" ? ".exe" : "";
  function add(relative, mode = 0o700) {
    const file = path.join(dir, relative);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, "", { mode });
    return file;
  }
  const debug = add("target/debug/ulang" + suffix);
  assert.equal(tasks.command(config, api), "ulang" + suffix, "no compiler checkout marker");
  add("crates/u-cli/Cargo.toml");
  assert.equal(tasks.command(config, api), debug);
  add("crates/u-lsp/Cargo.toml");
  const server = add("target/release/u-lsp" + suffix);
  assert.equal(tasks.command(config, api), debug);
  const release = add("target/release/ulang" + suffix);
  assert.equal(tasks.command(config, api), release);
  fs.mkdirSync(path.join(dir, "target/debug/u-lsp" + suffix));
  assert.equal(tasks.serverPath(config, api), server);
  assert.equal(tasks.command(config, api), release);
  api.workspace.isTrusted = false;
  assert.equal(tasks.command(config, api), "ulang" + suffix);
  assert.equal(tasks.serverPath(config, api), "u-lsp");
});

test("automatic discovery skips non-executables and tool links outside the checkout", {
  skip: process.platform === "win32"
}, t => {
  const { api, config, folders, settings } = workspaceFixture(t);
  const root = folders[1].uri.fsPath;
  const outside = path.join(folders[2].uri.fsPath, "ulang");
  fs.writeFileSync(outside, "", { mode: 0o700 });
  for (const crate of ["u-lsp", "u-cli"]) {
    fs.mkdirSync(path.join(root, "crates", crate), { recursive: true });
    fs.writeFileSync(path.join(root, "crates", crate, "Cargo.toml"), "");
  }
  const debug = path.join(root, "target", "debug");
  const release = path.join(root, "target", "release");
  fs.mkdirSync(debug, { recursive: true });
  fs.mkdirSync(release);
  fs.writeFileSync(path.join(debug, "u-lsp"), "", { mode: 0o600 });
  fs.writeFileSync(path.join(release, "u-lsp"), "", { mode: 0o700 });
  fs.writeFileSync(path.join(release, "ulang"), "", { mode: 0o600 });
  fs.symlinkSync(outside, path.join(debug, "ulang"));
  assert.equal(tasks.serverPath(config, api), path.join(release, "u-lsp"));
  assert.equal(tasks.command(config, api), "ulang");
  settings["cli.path"] = outside;
  assert.equal(tasks.command(config, api), outside);
});

function exportFixture(t) {
  const fixture = workspaceFixture(t);
  const { api, config, folders, docs, launches } = fixture;
  const doc = docs[1];
  const root = folders[1].uri.fsPath;
  fs.writeFileSync(path.join(root, "u.toml"), '[package]\nname="sample"');
  const cwd = path.join(root, "models & data");
  fs.mkdirSync(cwd);
  const file = doc.uri.fsPath = path.join(cwd, "model.u");
  fs.writeFileSync(file, "pub let result = 42");
  const opened = [], listeners = new Set();
  api.Uri = { file: fsPath => ({ scheme: "file", fsPath }) };
  api.window.showTextDocument = async (uri, options) => opened.push({ uri, options });
  api.tasks.executeTask = async task => {
    launches.push(task);
    return { task };
  };
  api.tasks.onDidEndTaskProcess = callback => {
    listeners.add(callback);
    return { dispose: () => listeners.delete(callback) };
  };
  return { ...fixture, doc, file, cwd, opened, listeners,
    generate: options => tasks.execute("python-stub", options, config, api),
    run: options => tasks.execute("export-pyi", options, config, api) };
}

test("Python stub and interface generation are offered only for trusted .u files", () => {
  const { commands, menus } = manifest.contributes;
  for (const [id, title] of [["u.exportPythonTypeStub", "U: Export Python Type Stub"],
    ["u.generatePythonInterface", "U: Generate Python Interface"]]) {
    const command = commands.find(c => c.command === id);
    assert.equal(command.title, title);
    for (const condition of ["isWorkspaceTrusted", "editorLangId == u", "resourceScheme == file", "resourceExtname == .u"]) {
      assert.ok(command.enablement.split(" && ").includes(condition));
    }
    for (const where of ["commandPalette", "editor/context"]) {
      assert.equal(menus[where].find(c => c.command === id).when, command.enablement);
    }
  }
});

test("interface generation explicitly chooses static or live for both preview and creation", async t => {
  const { api, folders, cwd, settings, launches, generate, listeners, opened } = exportFixture(t);
  const interpreter = path.join(cwd, "bin", "python");
  settings["python.interpreter"] = interpreter;
  settings["python.inspectionTimeout"] = 23;
  fs.writeFileSync(path.join(cwd, "pyvenv.cfg"), "");
  const args = ["python-stub", "tools.model", "--timeout", "23"];
  const file = path.join(cwd, "tools", "model.ui");
  api.window.showQuickPick = choices => {
    if (choices[0].source) {
      assert.deepEqual(choices.map(c => c.source), ["static", "live"]);
      assert.match(choices[0].description, /without importing/);
      assert.match(choices[1].description, /Runs Python/);
      return choices[0];
    }
    return choices.find(c => c.mode === "preview");
  };
  api.window.showInputBox = options => {
    assert.ok(options.prompt.includes(cwd));
    assert.match(options.validateInput("../outside"), /module name/);
    return " tools.model ";
  };
  await generate();
  assert.equal(launches[0].folder, folders[1]);
  assert.deepEqual(launches[0].execution.options, {
    cwd, env: { VIRTUAL_ENV: cwd, ULANG_PYTHON_ENV: cwd, ULANG_WORKSPACE_ROOT: folders[1].uri.fsPath }
  });
  assert.deepEqual(launches[0].execution.args, [...args, "--static", "--interpreter", interpreter]);
  assert.equal(fs.existsSync(path.dirname(file)), false);
  assert.equal(listeners.size, 0);
  await generate({ source: "live", module: "tools.model", mode: "preview" });
  assert.deepEqual(launches[1].execution.args, [...args, "--interpreter", interpreter]);
  let execution;
  api.tasks.executeTask = async task => {
    launches.push(task);
    return (execution = { task });
  };
  await generate({ source: "static", module: "tools.model", mode: "create" });
  assert.deepEqual(launches[2].execution.args,
    [...args, "--static", "--interpreter", interpreter, "--output", file]);
  assert.ok(fs.statSync(path.dirname(file)).isDirectory());
  const [finish] = listeners;
  finish({ execution, exitCode: 1 });
  assert.equal(listeners.size, 0);
  assert.equal(launches.length, 3, "A static failure must not retry with a live import");
  assert.deepEqual(opened, []);
  fs.writeFileSync(file, "existing");
  for (const source of ["static", "live"]) {
    await assert.rejects(generate({ source, module: "tools.model", mode: "create" }), /Refusing to replace/);
  }
  assert.equal(fs.readFileSync(file, "utf8"), "existing");
  assert.equal(launches.length, 3);
});

test("interface generation ignores cancelled, stale and untrusted prompts", async t => {
  const { api, docs, doc, cwd, launches, generate } = exportFixture(t);
  const options = { source: "static", module: "data.example", mode: "create" };
  await assert.rejects(generate({ ...options, source: "auto" }), /local declarations/);
  await assert.rejects(generate({ ...options, module: "../outside" }), /module name/);
  await generate({ ...options, ...docs[0].uri });
  api.window.showQuickPick = () => undefined;
  await generate({ module: "data.example", mode: "create" });
  await generate({ source: "static", module: "data.example" });
  api.window.showInputBox = () => undefined;
  await generate({ source: "static", mode: "create" });
  for (const change of [() => doc.version++, () => { api.window.activeTextEditor.document = docs[0]; },
    () => { api.workspace.isTrusted = false; }]) {
    api.window.activeTextEditor.document = doc;
    api.window.showQuickPick = choices => { change(); return choices.find(c => c.mode === "create"); };
    await generate({ source: "static", module: "data.example" });
  }
  await generate(options);
  assert.deepEqual(launches, []);
  assert.equal(fs.existsSync(path.join(cwd, "data")), false);
});

test("interface creation preserves dangling links and refuses linked parent directories", {
  skip: process.platform === "win32"
}, async t => {
  const { cwd, folders, launches, generate } = exportFixture(t);
  fs.symlinkSync(folders[2].uri.fsPath, path.join(cwd, "tools"));
  fs.symlinkSync(path.join(cwd, "missing"), path.join(cwd, "adapter.ui"));
  const options = { source: "static", mode: "create" };
  await assert.rejects(generate({ ...options, module: "tools.model" }), /without links/);
  await assert.rejects(generate({ ...options, module: "adapter" }), /Refusing to replace/);
  assert.deepEqual(launches, []);
});

test("preview saves confirmed edits and exports the active file without invoking Python", async t => {
  const { api, doc, file, cwd, folders, listeners, launches, settings, run } = exportFixture(t);
  settings["cli.path"] = path.join(cwd, "tools", "ulang");
  fs.writeFileSync(path.join(cwd, "pyvenv.cfg"), "");
  settings["python.interpreter"] = path.join(cwd, "bin", "python");
  doc.isDirty = true;
  doc.save = async () => { doc.isDirty = false; ++doc.version; return true; };
  api.window.showQuickPick = choices => {
    assert.ok(doc.isDirty);
    return choices.find(item => item.mode === "preview");
  };
  await run();
  assert.equal(doc.isDirty, false);
  assert.equal(launches.length, 1);
  const task = launches[0];
  assert.equal(task.folder, folders[1]);
  assert.equal(task.execution.file, settings["cli.path"]);
  assert.deepEqual(task.execution.args, ["export-pyi", file]);
  assert.deepEqual(task.execution.options, { cwd, env: {} });
  assert.equal(listeners.size, 0);
});

test("creation checks the chosen top-level module and watches only its own process", async t => {
  const { api, file, cwd, launches, opened, listeners, run } = exportFixture(t);
  api.window.showQuickPick = choices => choices.find(item => item.mode === "create");
  api.window.showInputBox = input => {
    assert.equal(input.value, "model");
    assert.match(input.validateInput("import"), /module name/);
    assert.match(input.validateInput("a.b"), /module name/);
    assert.equal(input.validateInput("match"), undefined);
    return "batch_π";
  };
  let execution;
  const execute = api.tasks.executeTask;
  api.tasks.executeTask = async task => (execution = await execute(task));
  await run();
  const target = path.join(cwd, "batch_π.pyi");
  assert.deepEqual(launches[0].execution.args, ["export-pyi", file, "--output", target]);
  const [finish] = listeners;
  finish({ execution: {}, exitCode: 0 });
  assert.equal(listeners.size, 1);
  assert.deepEqual(opened, []);
  fs.writeFileSync(target, "result: int");
  finish({ execution, exitCode: 0 });
  assert.equal(listeners.size, 0);
  assert.deepEqual(opened, [{ uri: api.Uri.file(target), options: { preview: true, preserveFocus: true } }]);
});

test("export rejects invalid modules, unsupported destinations and collisions before launch", async t => {
  const { api, cwd, doc, launches, run } = exportFixture(t);
  for (const module of ["", "12", "a.b", "my-stub", "../escape", "x\\y", "api.pyi", "class", "True",
    "__debug__", "x\u200d", "Ｋ", "beta\n", "\u0000", "--help", 7]) {
    await assert.rejects(run({ module, mode: "create" }), /module name/);
  }
  await assert.rejects(run({ mode: "replace" }), /create or preview/);
  const target = path.join(cwd, "saved.pyi");
  fs.writeFileSync(target, "keep");
  fs.mkdirSync(path.join(cwd, "directory.pyi"));
  for (const module of ["saved", "directory"]) {
    await assert.rejects(run({ module, mode: "create" }), /Refusing to replace/);
  }
  if (process.platform !== "win32") {
    fs.symlinkSync("missing", path.join(cwd, "dangling.pyi"));
    await assert.rejects(run({ module: "dangling", mode: "create" }), /Refusing to replace/);
  }
  doc.isDirty = true;
  doc.save = async () => {
    fs.writeFileSync(path.join(cwd, "raced.pyi"), "concurrent writer");
    doc.isDirty = false;
    return true;
  };
  await assert.rejects(run({ module: "raced", mode: "create" }), /Refusing to replace/);
  assert.equal(fs.readFileSync(target, "utf8"), "keep");
  assert.equal(fs.readFileSync(path.join(cwd, "raced.pyi"), "utf8"), "concurrent writer");
  assert.deepEqual(launches, []);
  api.window.showInputBox = () => assert.fail("preview must not ask about an output file");
  await run({ mode: "preview" });
  assert.equal(launches.length, 1);
});

test("cancelled, stale and unsuccessful exports leave other editors alone", async t => {
  const { api, doc, docs, cwd, launches, opened, listeners, run } = exportFixture(t);
  const create = { mode: "create", module: "service" };
  doc.isDirty = true;
  doc.save = () => assert.fail("do not save after cancelling or switching");
  api.window.showQuickPick = () => undefined;
  await run();
  api.window.showInputBox = () => undefined;
  await run({ mode: "create" });
  api.window.showInputBox = () => { doc.version++; return "service"; };
  await run({ mode: "create" });
  api.window.showQuickPick = () => {
    api.window.activeTextEditor.document = docs[0];
    return create;
  };
  await run();
  api.window.activeTextEditor.document = doc;
  await run(docs[0].uri);
  doc.save = () => false;
  await run(create);
  doc.save = () => { api.workspace.isTrusted = false; return true; };
  await run(create);
  doc.isDirty = false;
  await run(create);
  api.workspace.isTrusted = true;
  assert.deepEqual(launches, []);
  let execution;
  api.tasks.executeTask = async task => (execution = { task });
  for (const end of ["failure", "cancel", "changed", "switch", "untrusted"]) {
    api.window.activeTextEditor.document = doc;
    await run({ ...create, module: end });
    fs.writeFileSync(path.join(cwd, end + ".pyi"), "result: int");
    if (end === "changed") ++doc.version;
    if (end === "switch") api.window.activeTextEditor.document = docs[0];
    if (end === "untrusted") api.workspace.isTrusted = false;
    const [finish] = listeners;
    finish({ execution, exitCode: end === "failure" ? 1 : end === "cancel" ? undefined : 0 });
    assert.equal(listeners.size, 0);
    assert.deepEqual(opened, []);
  }
});

test("a source link back into a trusted folder cannot write through an outside parent", {
  skip: process.platform === "win32"
}, async t => {
  const { cwd, doc, file, folders, launches, run } = exportFixture(t);
  const outside = folders[2].uri.fsPath;
  const link = path.join(cwd, "link");
  fs.symlinkSync(outside, link, "dir");
  fs.symlinkSync(file, path.join(outside, "script.u"));
  doc.uri.fsPath = path.join(link, "script.u");
  await run({ mode: "create", module: "escape" });
  assert.deepEqual(launches, []);
});

test("a generated path changed into a link before the task notification stays closed", {
  skip: process.platform === "win32"
}, async t => {
  const { api, file, cwd, listeners, opened, run } = exportFixture(t);
  const execution = {};
  api.tasks.executeTask = async () => execution;
  await run({ mode: "create", module: "service" });
  fs.symlinkSync(file, path.join(cwd, "service.pyi"));
  const [finish] = listeners;
  finish({ execution, exitCode: 0 });
  assert.equal(listeners.size, 0);
  assert.deepEqual(opened, []);
});
