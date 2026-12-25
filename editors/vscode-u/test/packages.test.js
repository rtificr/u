const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { pathToFileURL } = require("node:url");
const { createManager, inputError, nativeError, gitError } = require("../packages");
const { environmentMetadata, watchSource } = require("../python");

function channel() {
  const handlers = new Set();
  return {
    on(callback) {
      handlers.add(callback);
      return { dispose: () => handlers.delete(callback) };
    },
    fire(value) {
      for (const handler of handlers) handler(value);
    },
    get size() { return handlers.size; }
  };
}

function fixture(t, { manifest = true, interpreter = "" } = {}) {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "u-package-editor-"));
  t.after(() => fs.rmSync(temp, { recursive: true, force: true }));
  const base = fs.realpathSync(temp);
  const root = path.join(base, "a project & demo");
  const src = path.join(root, "src");
  fs.mkdirSync(src, { recursive: true });
  if (manifest) fs.writeFileSync(path.join(root, "u.toml"), '[package]\nname = "demo"\n');
  const uri = fsPath => ({ scheme: "file", fsPath, toString: () => pathToFileURL(fsPath).href });
  const folder = { uri: uri(root) };
  const doc = { languageId: "u", uri: uri(path.join(src, "main.u")), version: 5, isDirty: true };
  fs.writeFileSync(doc.uri.fsPath, "use sklearn\n");
  const processEnd = channel(), taskEnd = channel();
  const tasks = [], warnings = [], boxes = [], announcements = [], calls = [];
  const cli = path.join(base, "tool bin", "ulang");
  const config = { get(key, fallback) {
    if (key === "cli.path") return cli;
    if (key === "python.interpreter") return interpreter;
    return fallback;
  } };
  const api = {
    Uri: { file: uri },
    workspace: {
      isTrusted: true,
      workspaceFolders: [folder],
      getWorkspaceFolder: () => api.workspace.workspaceFolders[0],
      textDocuments: [doc]
    },
    window: {
      activeTextEditor: { document: doc },
      async showWarningMessage(...args) { warnings.push(args); return args[2]; },
      async showInputBox(input) { boxes.push(input); return "scikit-learn"; },
      async showInformationMessage(...args) { announcements.push(args); return args[1]; },
      setStatusBarMessage: message => announcements.push([message]),
      showErrorMessage: message => assert.fail(message)
    },
    tasks: {
      onDidEndTaskProcess: processEnd.on,
      onDidEndTask: taskEnd.on,
      async executeTask(task) {
        const execution = { task };
        tasks.push(execution);
        return execution;
      }
    },
    Task: class {
      constructor(definition, scope, name, source, execution) {
        Object.assign(this, { definition, scope, name, source, execution });
      }
    },
    TaskRevealKind: { Always: true },
    ProcessExecution: class {
      constructor(command, args, options) { Object.assign(this, { command, args, options }); }
    }
  };
  const manager = createManager(api, {
    config: () => config,
    refresh: async () => calls.push("refresh"),
    selectInterpreter: async () => calls.push("select")
  });
  t.after(manager.dispose);
  return { manager, base, root, api, tasks, calls, boxes, warnings, announcements, processEnd, taskEnd, doc, uri, cli };
}

test("package input accepts named requirements but never options, paths, source URLs or newlines", () => {
  for (const req of ["torch", "scikit-learn", "nvidia.cudnn", "PyYAML", "numpy>=2.0,<3", "jax[cpu]",
    "transformers[torch,vision]==4.*", "temp_0~=0.2", "torch==2.6.0+cpu", "numpy@2.3.1",
    "torch@2", "numpy@^2.0", "requests[socks]@~2.32.0", "requests[security, socks] >= 2.30"]) {
    assert.equal(inputError("add", req), undefined, req);
  }
  for (const req of ["", " ", undefined, "-r x", "-e", "-e.", "--index-url", "git+ssh://example",
    "pkg @ https://example", "../../env", "a;b", "a|b", "$(touch marker)", "foo\n", "foo\n--dry-run",
    "[foo]", "foo[]", "foo[--extra]", "foo[abc,]", "foo>=1 --quiet", "foo>=1, --upgrade",
    "foo@v1.a", "foo@2.0rc1", "foo@1.2.3.4", "foo@^", "x".repeat(513)]) {
    assert.ok(inputError("add", req), String(req));
    assert.ok(inputError("remove", req), String(req));
  }
  for (const req of ["torch<3", "transformers[vision]", "torch numpy"]) assert.ok(inputError("remove", req));
  assert.equal(inputError("remove", "scikit-learn"), undefined);
});

test("a quick fix always prompts for the real distribution and syncs exactly the active project", async t => {
  const f = fixture(t, { interpreter: path.join(os.tmpdir(), "other", "bin", "python") });
  const { manager, doc, tasks, processEnd, taskEnd, api, root, boxes, calls, cli } = f;
  await manager.run("add", { sourceUri: doc.uri.toString(), version: doc.version, name: "sklearn" });
  assert.equal(boxes.length, 1);
  assert.equal(boxes[0].value, undefined);
  assert.ok(boxes[0].prompt.includes(root));
  assert.doesNotMatch(JSON.stringify(boxes), /sklearn/);
  assert.ok(boxes[0].validateInput("--help"));
  const [execution] = tasks;
  const task = execution.task;
  assert.equal(task.scope, api.workspace.workspaceFolders[0]);
  assert.ok(task.execution instanceof api.ProcessExecution);
  assert.equal(task.execution.command, cli);
  assert.deepEqual(task.execution.args, ["add", "--python-only", "scikit-learn"]);
  assert.deepEqual(task.execution.options, { cwd: root });
  assert.equal(doc.isDirty, true);
  await manager.run("remove");
  assert.equal(tasks.length, 1);
  assert.match(f.warnings[0][0], /already running/);
  processEnd.fire({ execution: { task }, exitCode: 0 });
  assert.deepEqual(calls, []);
  fs.mkdirSync(path.join(root, ".venv"));
  fs.writeFileSync(path.join(root, ".venv", "pyvenv.cfg"), "");
  processEnd.fire({ execution, exitCode: 0 });
  taskEnd.fire({ execution });
  await new Promise(setImmediate);
  assert.deepEqual(calls, ["refresh", "select"]);
  assert.ok(f.announcements[0][0].includes(path.join(root, ".venv")));
  assert.equal(processEnd.size + taskEnd.size, 0);
});

test("sync needs confirmation and handles completion before executeTask has resolved", async t => {
  const { manager, api, tasks, warnings, calls, processEnd, taskEnd } = fixture(t);
  const ask = api.window.showWarningMessage;
  api.window.showWarningMessage = async () => undefined;
  await manager.run("sync");
  assert.deepEqual(tasks, []);
  api.window.showWarningMessage = ask;
  const launch = api.tasks.executeTask;
  api.tasks.executeTask = async task => {
    const execution = await launch(task);
    processEnd.fire({ execution, exitCode: 0 });
    taskEnd.fire({ execution });
    return execution;
  };
  await manager.run("sync");
  assert.equal(warnings[0][1].modal, true);
  assert.match(warnings[0][1].detail, /build code/);
  assert.deepEqual(tasks[0].task.execution.args, ["sync"]);
  assert.deepEqual(calls, ["refresh"]);
  assert.equal(processEnd.size + taskEnd.size, 0);
});

test("remove, cancellation, process failure, launch failure and disposal clean up independently", async t => {
  const { manager, api, tasks, processEnd, taskEnd, calls } = fixture(t);
  await manager.run("remove");
  assert.deepEqual(tasks[0].task.execution.args, ["remove", "--python-only", "scikit-learn"]);
  processEnd.fire({ execution: tasks[0], exitCode: 1 });
  assert.equal(processEnd.size + taskEnd.size, 0);
  await manager.run("remove");
  taskEnd.fire({ execution: tasks[1] });
  assert.equal(processEnd.size + taskEnd.size, 0);
  const launch = api.tasks.executeTask;
  api.tasks.executeTask = async () => { throw new Error("No CLI"); };
  await assert.rejects(manager.run("add"), /No CLI/);
  assert.equal(processEnd.size + taskEnd.size, 0);
  api.tasks.executeTask = launch;
  await manager.run("add");
  manager.dispose();
  processEnd.fire({ execution: tasks[2], exitCode: 0 });
  assert.deepEqual(calls, []);
  assert.equal(processEnd.size + taskEnd.size, 0);
});

test("quick fixes and prompts cannot authorize a stale, untrusted or newly nested target", async t => {
  const { manager, api, doc, tasks, boxes } = fixture(t);
  await manager.run("add", { sourceUri: doc.uri.toString(), version: 1 });
  await manager.run("add", { sourceUri: doc.uri.toString() + "x", version: doc.version });
  await manager.run("sync", { scheme: "file", fsPath: doc.uri.fsPath + "x" });
  await manager.run("sync", { scheme: "untitled", fsPath: doc.uri.fsPath });
  api.workspace.isTrusted = false;
  await manager.run("sync");
  api.workspace.isTrusted = true;
  assert.deepEqual(boxes, []);
  api.window.showInputBox = async () => undefined;
  await manager.run("add");
  api.window.showInputBox = async () => "--offline";
  await assert.rejects(manager.run("add"), /distribution/);
  api.window.showInputBox = async () => { doc.version++; return "torch"; };
  await manager.run("add");
  api.window.showInputBox = async () => {
    fs.writeFileSync(path.join(path.dirname(doc.uri.fsPath), "u.toml"), "");
    return "torch";
  };
  await manager.run("add");
  api.window.showInputBox = async () => { api.workspace.isTrusted = false; return "torch"; };
  await manager.run("add");
  assert.deepEqual(tasks, []);
});

test("loose files and a parent manifest outside the opened folder cannot modify packages", async t => {
  const { manager, api, base, root, tasks, boxes, warnings } = fixture(t, { manifest: false });
  await manager.run("add");
  assert.match(warnings[0][0], /init --bare/);
  fs.writeFileSync(path.join(base, "u.toml"), "");
  await manager.run("add");
  assert.match(warnings[1][0], /outside the trusted/);
  api.workspace.workspaceFolders = [];
  fs.writeFileSync(path.join(root, "u.toml"), "");
  await manager.run("add");
  assert.deepEqual(boxes, []);
  assert.deepEqual(tasks, []);
});

test("a dirty manifest or package symlink blocks changes even when created during a prompt", async t => {
  const { manager, root, base, api, uri, tasks } = fixture(t);
  api.window.showInputBox = async () => {
    api.workspace.textDocuments.push({ isDirty: true, uri: uri(path.join(root, "pyproject.toml")) });
    return "torch";
  };
  await assert.rejects(manager.run("add"), /Save your changes/);
  api.workspace.textDocuments.pop();
  if (process.platform !== "win32") {
    fs.symlinkSync(path.join(base, "outside"), path.join(root, "uv.lock"));
    await assert.rejects(manager.run("sync"), /regular file/);
    const other = fixture(t);
    fs.symlinkSync(base, path.join(other.root, ".venv"));
    await assert.rejects(other.manager.run("remove"), /regular directory/);
  }
  assert.deepEqual(tasks, []);
});

test("watch lock files and post-sync markers across platforms without watching installed sources", () => {
  for (const file of ["u.lock", "uv.lock", "app/pyproject.toml", "app/u.toml", "nested/.venv/pyvenv.cfg",
    ".u/installed", ".venv/.ulang-updated", "C:\\app\\.venv\\.ulang-updated", "C:\\app\\.u\\installed"]) {
    assert.ok(environmentMetadata(file), file);
    assert.ok(watchSource(file), file);
  }
  for (const file of ["pyvenv.cfg", "u.locked", ".env/.ulang-updated", "project/installed", "lib.py"]) {
    assert.equal(environmentMetadata(file), false, file);
  }
});

test("native name and Git prompts reject flags, shell text, credentials and malformed input", () => {
  for (const value of ["math", "math@^1", "io-tools@>=1.0, <2", "u_math@1.2.3-rc.1", "log@~2.0", "data@*"]) {
    assert.equal(nativeError(true, value), undefined, value);
  }
  for (const value of ["--dev", "-r", "math --dev", "x@--flag", "A", "a@foo", "x\n", "x@^1\n--dev",
    "$(touch marker)", "math;echo", "../math", "math@1, --git"]) assert.ok(nativeError(true, value), value);
  assert.ok(nativeError(false, "math@^1"));
  assert.equal(nativeError(false, "math"), undefined);
  for (const url of ["https://example.org/org/demo.git", "ssh://git@example.org/org/demo", "git@example.org:org/demo"]) {
    assert.equal(gitError(url), undefined, url);
  }
  for (const url of ["http://example.org/test", "https://abc@example.org/t", "https://u:p@example.org/q",
    "ssh://git:pw@example.org/q", "https://example.org/test?token", "file:///home/user/pkg", "--help",
    "https://example.org/foo\n--option", "https://example.org/test#branch", "git@example.org:path;uname"]) {
    assert.ok(gitError(url), url);
  }
});

test("manifest commands work in any TOML language mode, block unsaved manifests and target their own folder", async t => {
  const { manager, api, root, uri, tasks, processEnd } = fixture(t);
  const manifest = { uri: uri(path.join(root, "u.toml")), languageId: "toml", version: 1 };
  let opened;
  api.window.showTextDocument = async file => { opened = file; };
  await manager.run("open");
  assert.equal(opened.fsPath, manifest.uri.fsPath);
  api.workspace.textDocuments.push(manifest);
  api.window.activeTextEditor = { document: manifest };
  manifest.isDirty = true;
  await assert.rejects(manager.run("sync"), /Save your changes/);
  manifest.isDirty = false;
  await manager.run("sync");
  assert.equal(tasks[0].task.execution.options.cwd, root);
  processEnd.fire({ execution: tasks[0], exitCode: 0 });
  manifest.languageId = "plaintext";
  await manager.run("add");
  assert.deepEqual(tasks[1].task.execution.args, ["add", "--python-only", "scikit-learn"]);
});

test("native registry, Git and development dependency tasks pass only validated literal arguments", async t => {
  const { manager, api, tasks, processEnd } = fixture(t);
  api.window.showQuickPick = async choices => choices.find(c => c.source === "registry");
  api.window.showInputBox = async () => "math@>=1.0, <2";
  api.window.showWarningMessage = async (_, options, normal, dev) => {
    assert.equal(options.modal, true);
    return dev;
  };
  await manager.run("addNative");
  assert.deepEqual(tasks[0].task.execution.args, ["add", "--native", "math@>=1.0, <2", "--dev"]);
  processEnd.fire({ execution: tasks[0], exitCode: 0 });
  api.window.showInputBox = async () => "math";
  await manager.run("removeNative");
  assert.deepEqual(tasks[1].task.execution.args, ["remove", "--native", "math", "--dev"]);
  processEnd.fire({ execution: tasks[1], exitCode: 0 });
  api.window.showQuickPick = async choices => choices.find(c => c.source === "git");
  api.window.showWarningMessage = async (_, options, normal) => normal;
  api.window.showInputBox = async () => "https://example.org/lib.git";
  await manager.run("addNative");
  assert.deepEqual(tasks[2].task.execution.args, ["add", "--git", "https://example.org/lib.git"]);
  processEnd.fire({ execution: tasks[2], exitCode: 0 });
  api.window.showInputBox = async () => "https://token@example.org/lib.git";
  await assert.rejects(manager.run("addNative"), /trusted HTTPS/);
  api.window.showInputBox = async () => "https://example.org/lib.git";
  api.window.showWarningMessage = async () => undefined;
  await manager.run("addNative");
  assert.equal(tasks.length, 3);
});

test("native package picker rejects outside and stale folders and keeps unusual paths literal", async t => {
  const { manager, api, tasks, base, root, uri } = fixture(t);
  const local = path.join(root, "-library & utils");
  fs.mkdirSync(local);
  for (const dir of [local, base]) fs.writeFileSync(path.join(dir, "u.toml"), '[package]\nname = "library"\n');
  api.window.showQuickPick = async choices => choices.find(c => c.source === "path");
  api.window.showOpenDialog = async () => [uri(base)];
  await manager.run("addNative");
  api.window.showOpenDialog = async () => [uri(local)];
  const confirm = api.window.showWarningMessage;
  api.window.showWarningMessage = async () => {
    api.workspace.isTrusted = false;
    return "dependencies";
  };
  await manager.run("addNative");
  assert.deepEqual(tasks, []);
  api.workspace.isTrusted = true;
  api.window.showWarningMessage = confirm;
  await manager.run("addNative");
  assert.deepEqual(tasks[0].task.execution.args, ["add", "--path", "." + path.sep + "-library & utils"]);
});
