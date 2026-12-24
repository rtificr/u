const { test } = require("node:test");
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { PassThrough } = require("node:stream");
const { createRunner } = require("../selection");
const manifest = require("../package.json");

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "u selection "));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const folder = { uri: { scheme: "file", fsPath: root } };
  const cwd = path.join(root, "data & models");
  fs.mkdirSync(cwd);
  const file = path.join(cwd, "experiment.u");
  fs.writeFileSync(file, "original");
  const selection = { start: { line: 2, character: 3 }, isEmpty: false, isEqual(other) { return this === other; } };
  const doc = {
    isDirty: true, uri: { scheme: "file", fsPath: file }, languageId: "u", version: 1,
    text: 'print("a & b")\n6 * 7',
    getText(range) { assert.equal(range, selection); return this.text; },
    save() { assert.fail("the command must not save modified text"); }
  };
  const editor = { document: doc, selection, selections: [selection] };
  const output = {
    text: "", clear() { this.text = ""; }, show(preserveFocus) { this.visible = preserveFocus; },
    append(chunk) { assert.ok(!this.disposed); this.text += chunk; },
    dispose() { assert.ok(!this.disposed); this.disposed = true; }
  };
  const warnings = [];
  const errors = [];
  const events = new EventEmitter();
  const token = {
    onCancellationRequested(fn) { events.on("cancel", fn); return { dispose: () => events.off("cancel", fn) }; }
  };
  const api = {
    ProgressLocation: { Notification: 1 },
    workspace: {
      isTrusted: true, workspaceFolders: [folder],
      getWorkspaceFolder(uri) { return uri.fsPath.startsWith(root + path.sep) && this.workspaceFolders[0]; }
    },
    window: {
      activeTextEditor: editor,
      showWarningMessage: message => warnings.push(message),
      showErrorMessage: message => errors.push(message),
      withProgress(options, fn) { assert.equal(options.cancellable, true); return fn(undefined, token); },
      createOutputChannel(name) { assert.equal(name, "U Selection"); return output; }
    }
  };
  const children = [];
  let launched;
  const spawn = (binary, args, options) => {
    const child = Object.assign(new EventEmitter(), {
      exitCode: null, signalCode: null, binary, args, options,
      stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough(),
      kill(signal) { this.signalCode = signal; setImmediate(() => this.emit("close", null, signal)); },
      finish(code) {
        this.exitCode = code;
        this.stdout.end();
        this.stderr.end();
        setImmediate(() => this.emit("close", code, null));
      }
    });
    children.push(child);
    launched?.(child);
    return child;
  };
  const cli = path.join(root, "custom tools", "ulang");
  const config = { get: (key, fallback) => key === "cli.path" ? cli : fallback };
  const runner = createRunner(api, spawn);
  t.after(() => {
    runner.dispose();
    assert.equal(events.listenerCount("cancel"), 0);
  });
  const run = () => runner.run(config);
  async function start() {
    const started = new Promise(resolve => { launched = resolve; });
    const pending = run();
    const child = await Promise.race([started, pending]);
    assert.ok(child && children.includes(child), "expected a child process");
    return { pending, child };
  }
  return { api, editor, doc, file, cli, cwd, output, warnings, errors, children, events, runner, run, start };
}

test("the context menu and palette limit selection execution to trusted U source", () => {
  const { commands, menus } = manifest.contributes;
  const command = commands.find(c => c.command === "u.runSelection");
  const menu = menus["editor/context"].find(item => item.command === command.command);
  assert.equal(menu.when, command.enablement);
  for (const key of ["isWorkspaceTrusted", "editorHasSelection", "resourceScheme == file", "resourceExtname == .u"]) {
    assert.ok(menu.when.includes(key));
  }
});

test("only selected, line-aligned UTF-8 reaches stdin, with a literal executable and script-relative cwd", async t => {
  const f = fixture(t);
  const { pending, child } = await f.start();
  assert.equal(child.binary, f.cli);
  assert.deepEqual(child.args, ["run", "--echo", "--stdin-filename", f.file, "-"]);
  assert.equal(child.options.cwd, f.cwd);
  assert.equal(child.options.env.ULANG_WORKSPACE_ROOT, f.api.workspace.workspaceFolders[0].uri.fsPath);
  assert.equal(child.options.shell, false);
  assert.equal(child.stdin.read().toString(), "\n\n   " + f.doc.text);
  assert.equal(fs.readFileSync(f.file, "utf8"), "original");
  child.stdout.write("42\n");
  assert.ok(f.output.visible && f.output.text.includes("42\n"), "output should stream before close");
  child.finish(0);
  assert.deepEqual(await pending, { code: 0, stdout: "42\n", stderr: "", cancelled: false });
});

test("no launch for empty, multiple, stale, untrusted or out-of-folder selections", async t => {
  const f = fixture(t);
  f.api.workspace.isTrusted = false;
  await f.run();
  f.api.workspace.isTrusted = true;
  f.editor.selection.isEmpty = true;
  await f.run();
  f.editor.selection.isEmpty = false;
  f.doc.text = " \n";
  await f.run();
  f.doc.text = "42";
  f.editor.selections.push(f.editor.selection);
  await f.run();
  f.editor.selections.pop();
  f.doc.uri.scheme = "untitled";
  await f.run();
  f.doc.uri.scheme = "file";
  f.doc.uri.fsPath = f.file + "i";
  await f.run();
  f.doc.uri.fsPath = path.join(os.tmpdir(), "outside.u");
  await f.run();
  f.doc.uri.fsPath = f.file;
  const progress = f.api.window.withProgress;
  f.api.window.withProgress = (...args) => { ++f.doc.version; return progress(...args); };
  await f.run();
  assert.equal(f.children.length, 0);
});

test("large output is drained and bounded separately from split UTF-8 diagnostics", async t => {
  const f = fixture(t);
  const { pending, child } = await f.start();
  child.stdout.write(Buffer.alloc(600 * 1024, 65));
  child.stdout.write("more");
  const message = Buffer.from("× late error");
  child.stderr.write(message.subarray(0, 1));
  child.stderr.write(message.subarray(1));
  child.finish(1);
  const result = await pending;
  assert.equal(result.stdout.length, 512 * 1024);
  assert.equal(result.stderr, "× late error");
  assert.equal(f.output.text.match(/truncated/g).length, 1);
  assert.match(f.output.text, /× late error/);
  assert.match(f.output.text, /exited with code 1/);
});

test("selection execution does not load a parent project outside the open folder", async t => {
  const f = fixture(t);
  const root = f.api.workspace.workspaceFolders[0].uri.fsPath;
  fs.writeFileSync(path.join(root, "u.toml"), '[package]\nname = "suite"\n');
  f.api.workspace.workspaceFolders[0].uri.fsPath = f.cwd;
  await f.run();
  assert.match(f.warnings.at(-1), /outside the trusted workspace/);
  assert.equal(f.children.length, 0);
});

test("cancellation, workspace removal and disposal terminate the current child and detach listeners", async t => {
  const f = fixture(t);
  let { pending } = await f.start();
  await f.run();
  assert.equal(f.children.length, 1);
  assert.match(f.warnings[0], /running/);
  f.events.emit("cancel");
  assert.ok((await pending).cancelled);
  assert.match(f.output.text, /cancelled/);
  ({ pending } = await f.start());
  const folders = f.api.workspace.workspaceFolders;
  f.api.workspace.workspaceFolders = [];
  f.runner.workspaceChanged();
  assert.ok((await pending).cancelled);
  f.api.workspace.workspaceFolders = folders;
  ({ pending } = await f.start());
  f.runner.dispose();
  assert.ok((await pending).cancelled);
  assert.ok(f.output.disposed);
});

test("a missing CLI reports the launch error and releases the runner for retry", async t => {
  const f = fixture(t);
  const { pending } = await f.start();
  f.children[0].emit("error", new Error("ENOENT"));
  f.children[0].finish(-2);
  assert.equal(await pending, undefined);
  assert.match(f.errors[0], /u\.cli\.path.*ENOENT/);
  const { pending: retry } = await f.start();
  f.children[1].finish(0);
  assert.equal((await retry).code, 0);
});
