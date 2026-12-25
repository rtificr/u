const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const os = require("node:os");
const path = require("node:path");
const python = require("../python");
const manifest = require("../package.json");

test("only well-formed dotted imports resolved by the server offer inspection", () => {
  const candidates = ["math", "local.model", "other"];
  assert.equal(python.moduleOnLine(" use math", candidates), "math");
  assert.equal(python.moduleOnLine("pub use local.model as m  # message", candidates), "local.model");
  assert.equal(python.moduleOnLine("use math; # import", candidates), "math");
  for (const input of ["use math; use other", "use local", "use math.", "use math..sin", "use math.sin", "use math + other",
    "use math as ", "use missing", "# use math", "print('use math')"]) {
    assert.equal(python.moduleOnLine(input, candidates), undefined, input);
  }
  for (const name of ["abc", "_demo", "a.b.c", "x".repeat(512)]) assert.ok(python.validModule(name));
  for (const name of ["", "a..b", "x.", ".x", "foo/bar", "1x", "a.1", "../config", "a-b", "x\n",
    "x".repeat(513), null, 3]) assert.equal(python.validModule(name), false, String(name));
});

test("inspection actions target only authorized grouped import branches and their aliases", () => {
  const range = (line, start, end = start) => ({ start: { line, character: start }, end: { line, character: end } });
  const text = "use math.{sin as sine, cos}";
  const status = {
    version: 8, available: ["math.sin"], loaded: ["math.cos"], failed: ["cmath.exp"],
    pending: ["cmath.log"],
    imports: [
      { module: "math.sin", range: range(0, 10, 21) },
      { module: "math.cos", range: range(0, 23, 26) },
      { module: "cmath.exp", range: range(2, 4, 16) },
      { module: "cmath.log", range: range(3, 4, 7) }
    ]
  };
  const modules = (where, info = status) => python.inspectionModules(info, 8, where, text);
  assert.deepEqual(modules(range(0, 18)), ["math.sin"]);
  assert.deepEqual(modules(range(0, 21)), ["math.sin"]);
  assert.deepEqual(modules(range(0, 23)), ["math.cos"]);
  assert.deepEqual(modules(range(0, 21, 23)), []);
  assert.deepEqual(modules(range(0, 0, text.length)), ["math.sin", "math.cos"]);
  assert.deepEqual(modules(range(2, 4, 16)), ["cmath.exp"]);
  assert.deepEqual(modules(range(3, 6)), []);
  assert.deepEqual(modules(range(4, 10)), []);
  assert.deepEqual(modules(range(0, 18), { ...status, version: 7 }), []);
  assert.deepEqual(modules(range(0, 18), { ...status, version: undefined }), []);
  assert.deepEqual(modules(range(0, 18), { ...status, interpreter: null }), []);
  assert.deepEqual(modules(range(0, 18), { ...status, imports: [] }), []);
  assert.deepEqual(modules(range(0, 18), { ...status, available: [] }), []);
  const sameLine = [...status.imports, status.imports[0], { module: "not a module", range: range(0, 0, 30) }];
  assert.deepEqual(modules(range(0, 18), { ...status, available: ["math.sin", "not a module"], imports: sameLine }),
    ["math.sin"]);
});

test("older servers retain only exact dotted import actions", () => {
  const status = { available: ["math", "math.sin", "math.cos"] };
  const range = { start: { line: 0, character: 5 }, end: { line: 0, character: 5 } };
  assert.deepEqual(python.inspectionModules(status, 1, range, "use math as m"), ["math"]);
  assert.deepEqual(python.inspectionModules(status, 1, range, "use math.{sin, cos}"), []);
  assert.deepEqual(python.inspectionModules(status, 1, range, "use math; use other"), []);
  assert.deepEqual(python.inspectionModules({ ...status, version: 1, imports: [] }, 1, range, "use math"), []);
});

test("watch local Python sources and stubs without reloading on environment or build churn", () => {
  for (const name of ["demo.py", "py.typed", "local/py.typed", "module-stubs/__init__.pyi",
    "/path/to/project/adapter.pyi", "C:\\My Folder\\project\\tool.py",
    "/my.venv/project/tools.py", "u.toml", "src/library.ui", "src/target.u"]) {
    assert.ok(python.watchSource(name), name);
  }
  for (const name of [".venv/lib/module.py", "site-packages/pkg/py.typed",
    "C:\\work\\.venv\\pkg\\py.typed", "build/pkg/py.typed", "target/py.typed", "C:\\project\\venv\\Scripts\\library.pyi",
    "/app/__pycache__/x.py", "site-packages/x.pyi", "target/debug/x.py", "node_modules/test.py",
    "src/.tox/x.py", "src/build/x.py", "src/dist/x.pyi", ".venv/pyproject.toml",
    "build/.venv/.ulang-updated", ".venv/lib/site-packages/u.lock", "node_modules/uv.lock"]) {
    assert.equal(python.watchSource(name), false, name);
  }
});

test("interpreter discovery preserves distinct venv paths and never launches candidates", async t => {
  const tmp = await fs.mkdtemp(path.join(os.tmpdir(), "u-pick-env-"));
  t.after(() => fs.rm(tmp, { recursive: true, force: true }));
  const root = await fs.realpath(tmp);
  const directory = path.join(root, "project", "src");
  await fs.mkdir(directory, { recursive: true });
  const candidate = async directory => {
    const result = path.join(directory, python.pythonPath);
    await fs.mkdir(path.dirname(result), { recursive: true });
    await fs.writeFile(path.join(directory, "pyvenv.cfg"), "");
    if (process.platform === "win32") await fs.writeFile(result, "");
    else await fs.symlink(process.execPath, result);
    return result;
  };
  const selected = await candidate(path.join(root, "project", ".venv"));
  const active = await candidate(path.join(root, "running"));
  const outer = await candidate(path.join(root, ".venv"));
  const workspace = await candidate(path.join(root, "other", "venv"));
  const choices = await python.interpreters({
    selected, active: path.join(root, "running"),
    directory, roots: [root, path.join(root, "other")]
  });
  assert.deepEqual(choices.filter(choice => choice.value.startsWith(root)).map(choice => choice.value),
    [selected, active, outer, workspace]);
  assert.equal(choices[0].description, "Configured interpreter");
  assert.equal(choices[0].label, ".venv");
  const linked = await python.interpreters({
    selected, pythonSelection: active, pythonDefault: path.join(root, "other", "venv"), active: ""
  });
  assert.deepEqual(linked.map(item => [item.description, item.value]), [
    ["Configured interpreter", selected], ["Python extension", active], ["Python default", workspace]
  ]);
  assert.equal(await python.executable(root), false);
  assert.equal(await python.executable(path.join(root, "missing")), false);
  if (process.platform !== "win32") {
    const noPermission = path.join(root, "pyvenv.cfg");
    await fs.writeFile(noPermission, "", { mode: 0o600 });
    assert.equal(await python.executable(noPermission), false);
  }
});

test("interpreter choices distinguish a file's project, another workspace and an outside directory", async t => {
  const tmp = await fs.mkdtemp(path.join(os.tmpdir(), "u-python-folders-"));
  t.after(() => fs.rm(tmp, { recursive: true, force: true }));
  const dir = await fs.realpath(tmp);
  const outer = path.join(dir, "outer");
  const nested = path.join(outer, "nested");
  const source = path.join(nested, "src");
  await fs.mkdir(source, { recursive: true });
  const make = async root => {
    const env = path.join(root, ".venv");
    const exe = path.join(env, python.pythonPath);
    await fs.mkdir(path.dirname(exe), { recursive: true });
    await fs.writeFile(path.join(env, "pyvenv.cfg"), "");
    await fs.writeFile(exe, "", { mode: 0o700 });
    return exe;
  };
  const outside = await make(dir);
  const parent = await make(outer);
  const local = await make(nested);
  const choices = async (directory, roots, selected = "") => (await python.interpreters({
    directory, roots, selected, active: ""
  })).map(c => [c.value, c.description]);
  assert.deepEqual(await choices(source, [outer, nested]), [
    [local, "Project environment"], [parent, "Workspace environment"]
  ]);
  assert.deepEqual(await choices(source, [nested]), [[local, "Project environment"]]);
  assert.deepEqual(await choices(dir, [nested]), [[local, "Workspace environment"]]);
  assert.deepEqual(await choices(source, []), []);
  assert.deepEqual(await choices(source, [nested], outside), [
    [outside, "Configured interpreter"], [local, "Project environment"]
  ]);
});

test("the picker skips external environment and marker links but preserves a venv's interpreter link", {
  skip: process.platform === "win32"
}, async t => {
  const tmp = await fs.mkdtemp(path.join(os.tmpdir(), "u-python-links-"));
  t.after(() => fs.rm(tmp, { recursive: true, force: true }));
  const dir = await fs.realpath(tmp);
  const root = path.join(dir, "root");
  const src = path.join(root, "src");
  const external = path.join(dir, "outside");
  const valid = path.join(root, "venv");
  const linked = path.join(src, ".venv");
  for (const env of [external, valid, linked]) {
    const exe = path.join(env, python.pythonPath);
    await fs.mkdir(path.dirname(exe), { recursive: true });
    await fs.symlink(process.execPath, exe);
  }
  await fs.writeFile(path.join(external, "pyvenv.cfg"), "");
  await fs.writeFile(path.join(valid, "pyvenv.cfg"), "");
  await fs.symlink(path.join(external, "pyvenv.cfg"), path.join(linked, "pyvenv.cfg"));
  await fs.symlink(external, path.join(root, ".venv"));
  const choices = await python.interpreters({ directory: src, roots: [root], active: "" });
  assert.deepEqual(choices.map(c => c.value), [path.join(valid, python.pythonPath)]);
});

test("status reflects active work, errors and manual imports with bounded detail", () => {
  assert.match(python.summary({ interpreter: null }, true).detail, /unavailable outside/);
  const loading = python.summary({ pending: ["a", "b"], failed: ["c"], loaded: ["d"] }, true, "/venv/bin/python");
  assert.match(loading.text, /Inspecting 2/);
  assert.match(loading.detail, /Automatic Python/);
  assert.match(loading.detail, /Failed · c/);
  assert.match(loading.detail, /\/venv\/bin\/python/);
  const imports = { available: Array.from({ length: 11 }, (_, i) => "m" + i) };
  assert.match(python.summary(imports, false).text, /Inspect Python/);
  assert.match(python.summary(imports, false).detail, /\+3 more/);
  assert.doesNotMatch(python.summary(imports, true).text, /Inspect Python/);
  assert.match(python.summary({ failed: ["missing"] }).text, /errors/);
  assert.match(python.summary({ loaded: ["ok"] }).text, /Python/);
  assert.doesNotMatch(python.summary(undefined).text, /Python/);
});

function events() {
  const handlers = new Set();
  return {
    listen(fn) { handlers.add(fn); return { dispose: () => handlers.delete(fn) }; },
    fire() { for (const fn of handlers) fn(); },
    count() { return handlers.size; }
  };
}

function trial(t) {
  const metadata = events();
  const cancellation = events();
  const token = { isCancellationRequested: false, onCancellationRequested: cancellation.listen };
  const cancel = () => { token.isCancellationRequested = true; cancellation.fire(); };
  t.after(() => {
    assert.equal(metadata.count(), 0);
    assert.equal(cancellation.count(), 0);
  });
  return { changed: metadata.fire, cancel,
    complete: (next, timeout = 500) => python.completeAfterInspection(next, token, metadata.listen, timeout) };
}

const waiting = { isIncomplete: true, items: [] };
const ready = { isIncomplete: false, items: [{ label: "method" }] };

test("a notification during or after a dot request retries only an empty incomplete result", async t => {
  const { changed, complete } = trial(t);
  let calls = 0;
  const result = await complete(() => {
    if (++calls === 1) changed();
    if (calls === 2) setImmediate(changed);
    return calls < 3 ? waiting : ready;
  });
  assert.equal(calls, 3);
  assert.equal(result, ready);
  for (const immediate of [null, [], { isIncomplete: false, items: [] }, { ...ready, isIncomplete: true }]) {
    let count = 0;
    assert.equal(await complete(() => { ++count; changed(); return immediate; }), immediate);
    assert.equal(count, 1);
  }
});

test("cancellation ends pending suggestions without reopening them", async t => {
  const { changed, cancel, complete } = trial(t);
  let calls = 0;
  const pending = complete(() => { ++calls; return waiting; });
  setImmediate(cancel);
  assert.equal(await pending, undefined);
  changed();
  await complete(() => ++calls);
  assert.equal(calls, 1);
});

test("timeout and failed requests release all inspection listeners", async t => {
  const { complete } = trial(t);
  assert.equal(await complete(() => waiting, 10), waiting);
  await assert.rejects(complete(() => Promise.reject(new Error("disconnected"))), /disconnected/);
});

test("editor controls default to manual imports, call snippets and inspected diagnostics", () => {
  const properties = manifest.contributes.configuration.properties;
  assert.equal(properties["u.python.analysis"].default, "pyright");
  assert.equal(properties["u.python.autoInspectImports"].default, false);
  assert.equal(properties["u.completion.callSnippets"].default, true);
  assert.equal(properties["u.python.diagnostics"].default, true);
  assert.equal(properties["u.python.interpreter"].default, "");
  const ids = manifest.contributes.commands.map(c => c.command);
  assert.equal(ids.length, new Set(ids).size);
  for (const id of ["u.showStatus", "u.configurePython", "u.selectPythonInterpreter", "u.refreshPython",
    "u.addPythonPackage", "u.removePythonPackage", "u.syncPackages", "u.restartLanguageServer",
    "u.selectLanguageServer", "u.showOutput", "u.cancelPythonInspection"]) assert.ok(ids.includes(id));
});

test("declaration-only modules get a distinct status until live metadata arrives", () => {
  const status = { loaded: ["typed", "plain"], declarations: ["typed", "stale"] };
  assert.deepEqual(python.moduleGroups(status).declarations, ["typed"]);
  assert.deepEqual(python.moduleGroups(status).live, ["plain"]);
  const { detail } = python.summary(status, false);
  assert.match(detail, /Local declarations · typed/);
  assert.match(detail, /Ready · plain/);
  assert.doesNotMatch(detail, /stale/);
  assert.deepEqual(python.moduleGroups({ loaded: ["legacy"] }).live, ["legacy"]);
  assert.deepEqual(python.moduleGroups().declarations, []);
});

function source() {
  const signal = events();
  const token = { isCancellationRequested: false, onCancellationRequested: signal.listen };
  return {
    token, signal,
    cancel() { token.isCancellationRequested = true; signal.fire(); },
    dispose() { this.disposed = true; }
  };
}

test("the progress button cancels its own RPC and hides a late successful response", async () => {
  const progress = source();
  const request = source();
  const activity = [];
  const manual = python.inspections(() => request, state => activity.push(state));
  let finish;
  const result = manual.run(progress.token, token => new Promise(resolve => {
    assert.equal(token, request.token);
    finish = resolve;
  }));
  assert.equal(manual.size, 1);
  progress.cancel();
  assert.ok(request.token.isCancellationRequested);
  finish({ inspected: ["late"] });
  assert.equal(await result, undefined);
  assert.equal(manual.size, 0);
  assert.deepEqual(activity, [true, false]);
  assert.ok(request.disposed);
  assert.equal(progress.signal.count(), 0);
  await manual.run(progress.token, () => assert.fail("cancelled requests must not start"));
});

test("the cancellation command reaches every manual request and keeps failures visible", async () => {
  const activity = [];
  const manual = python.inspections(source, state => activity.push(state));
  const progress = [source(), source()];
  const pending = progress.map(p => manual.run(p.token, token => new Promise((_, reject) => {
    token.onCancellationRequested(() => reject(Object.assign(new Error("cancelled"), { code: -32800 })));
  })));
  assert.equal(manual.size, 2);
  manual.cancelAll();
  assert.deepEqual(await Promise.all(pending), [undefined, undefined]);
  assert.deepEqual(activity, [true, false]);
  assert.equal(manual.size, 0);
  for (const p of progress) assert.equal(p.signal.count(), 0);
  await assert.rejects(manual.run(progress[0].token, async () => { throw new Error("server unavailable"); }),
    /server unavailable/);
  assert.equal(progress[0].signal.count(), 0);
  assert.equal(manual.size, 0);
});
