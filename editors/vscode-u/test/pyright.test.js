// A real U server and the exact Pyright binary that ships in the VSIX.
// No VS Code installation, live Python executable or network required.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { tmpdir } = require("node:os");
const { pathToFileURL } = require("node:url");
const { createMessageConnection, StreamMessageReader, StreamMessageWriter } = require("vscode-jsonrpc/node");
const { Pyright, packagePaths } = require("../pyright");
const { PythonMap, hintLabel, members } = require("../pythonMap");
const { createWorkspace } = require("../pythonWorkspace");

const target = process.env.CARGO_TARGET_DIR || path.resolve(__dirname, "../../../target");
const binary = process.env.U_LSP || path.join(target, "debug", process.platform === "win32" ? "u-lsp.exe" : "u-lsp");
const url = path => pathToFileURL(path).href;

function fixture(t) {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(tmpdir(), "U Pyright 💡 ")));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true, maxRetries: 3 }));
  return dir;
}

async function server(t, dir, options = {}, env = process.env) {
  assert.ok(fs.existsSync(binary), "Build u-lsp or set U_LSP before running this integration test");
  const child = spawn(binary, [], { cwd: dir, env, stdio: ["pipe", "pipe", "inherit"] });
  const rpc = createMessageConnection(new StreamMessageReader(child.stdout), new StreamMessageWriter(child.stdin));
  const exited = once(child, "close");
  rpc.listen();
  t.after(async () => {
    const timer = setTimeout(() => child.kill(), 3000);
    try {
      await rpc.sendRequest("shutdown");
      await rpc.sendNotification("exit");
      assert.equal((await exited)[0], 0);
    } finally {
      clearTimeout(timer);
      rpc.dispose();
    }
  });
  const initialized = await rpc.sendRequest("initialize", {
    processId: process.pid, rootUri: url(dir), capabilities: {},
    initializationOptions: { workspaceTrusted: true, pythonAnalysis: "pyright", ...options }
  });
  assert.equal(initialized.capabilities.experimental.pythonProjection, 1);
  await rpc.sendNotification("initialized", {});
  const uri = url(path.join(dir, "test.u"));
  let version = 0;
  const project = async text => {
    if (++version === 1) {
      await rpc.sendNotification("textDocument/didOpen", {
        textDocument: { uri, languageId: "u", version, text }
      });
    } else {
      await rpc.sendNotification("textDocument/didChange", {
        textDocument: { uri, version }, contentChanges: [{ text }]
      });
    }
    return rpc.sendRequest("u/pythonProjection", { uri, version });
  };
  return { rpc, uri, project };
}

function cursor(text, line, word, delta = 0) {
  const start = text.split("\n")[line].indexOf(word);
  assert.ok(start !== -1, word);
  return { line, character: start + delta };
}

function read(text) {
  return (start, end) => {
    const lines = text.split("\n").slice(start.line, end.line + 1);
    lines[lines.length - 1] = lines.at(-1).slice(0, end.character);
    lines[0] = lines[0].slice(start.character);
    return lines.join("\n");
  };
}

async function bridge(t, dir, interpreter) {
  const serverU = await server(t, dir, { pythonInterpreter: interpreter, pythonAutoInspect: true });
  let published;
  const py = new Pyright({
    root: dir, directory: dir, interpreter,
    diagnostics: params => { published = params; }
  });
  t.after(() => py.dispose());
  await py.ready;
  const uri = url(path.join(dir, "__ulang_test.py"));
  async function open(text) {
    const data = await serverU.project(text);
    assert.ok(data, "Expected a projection for " + text.slice(0, 100));
    assert.equal(data.interpreter, interpreter);
    const map = new PythonMap(data);
    const version = await py.update(uri, data.text);
    const query = (method, pos) => py.query(uri, method, pos);
    const at = (...args) => cursor(text, ...args);
    const symbol = (...args) => {
      const link = map.symbol(at(...args));
      assert.ok(link, "Unmapped " + args + " in\n" + data.text);
      return link.position;
    };
    const hover = async (...args) => (await query("hover", symbol(...args)))?.contents?.value;
    async function completions(...args) {
      const target = map.completion(at(...args), read(text));
      assert.ok(target, "No completion target at " + args);
      const result = target.kind === "keyword"
        ? await py.keywords(uri, target.position, map.lines)
        : await query("completion", target.position);
      return members(result, target.kind);
    }
    async function signature(...args) {
      const slot = map.slot(at(...args));
      assert.ok(slot, "No slot at " + args);
      return query("signatureHelp", slot.position);
    }
    async function diagnostics() {
      for (let i = 0; i < 200; i++) {
        if (published?.version === version) return map.diagnostics(published.diagnostics)
          .map(d => [d.code, read(text)(d.range.start, d.range.end)]);
        await new Promise(resolve => setTimeout(resolve, 25));
      }
      assert.fail("No versioned diagnostics");
    }
    return { data, map, hover, completions, signature, query, symbol, diagnostics };
  }
  return { ...serverU, open, py, uri };
}

test("static mode refuses inspection, distrust, stale buffers and local U or .ui modules", async t => {
  const dir = fixture(t);
  fs.writeFileSync(path.join(dir, "local.u"), "pub fn ready() -> bool: true\n");
  fs.writeFileSync(path.join(dir, "api.ui"), "module api\nfn run(value: int) -> int\n");
  fs.writeFileSync(path.join(dir, "api.py"), "raise Exception()\n");
  const { rpc, uri, project } = await server(t, dir, { pythonAutoInspect: true });
  assert.equal(await project("use api\nuse local\nlet x = api.run(2)\n"), null);
  const mixed = await project("use api\nuse math\nlet n = math.sqrt(api.run(2))\n");
  assert.ok(mixed);
  assert.doesNotMatch(mixed.text, /import api/);
  assert.match(mixed.text, /import math/);
  assert.equal((await rpc.sendRequest("u/pythonStatus", { uri })).automatic, false);
  assert.equal(await rpc.sendRequest("u/pythonProjection", { uri, version: 1 }), null);
  await assert.rejects(rpc.sendRequest("workspace/executeCommand", {
    command: "u.python.inspect", arguments: ["math", { uri }]
  }), /disabled/);
  await rpc.sendNotification("workspace/didChangeConfiguration", { settings: { workspaceTrusted: false } });
  assert.equal(await project("use math\nmath.sqrt(2)\n"), null);
  await rpc.sendNotification("textDocument/didClose", { textDocument: { uri } });
  assert.equal(await rpc.sendRequest("u/pythonProjection", { uri, version: 3 }), null);
});

test("venv interpreter links stay isolated, while standalone framework links find matching packages", {
  skip: process.platform === "win32"
}, async t => {
  const dir = fixture(t);
  const base = path.join(dir, "Python.framework", "Versions", "3.14");
  const env = path.join(dir, ".venv");
  const python = path.join(base, "bin", "python3.14");
  const selected = path.join(env, "bin", "python");
  const command = path.join(dir, "bin", "python3");
  const site = prefix => path.join(prefix, "lib", "python3.14", "site-packages");
  for (const where of [python, selected, command]) fs.mkdirSync(path.dirname(where), { recursive: true });
  for (const prefix of [env, base]) {
    fs.mkdirSync(site(prefix), { recursive: true });
    fs.mkdirSync(path.join(prefix, "lib", "python3.13", "site-packages"), { recursive: true });
  }
  fs.writeFileSync(python, "", { mode: 0o755 });
  fs.writeFileSync(path.join(env, "pyvenv.cfg"), "include-system-site-packages = false\n");
  fs.symlinkSync(python, command);
  fs.symlinkSync(command, selected);
  assert.deepEqual(await packagePaths(command, dir), [site(base)]);
  assert.deepEqual(await packagePaths(selected, dir), [site(env)]);
  assert.deepEqual(await packagePaths(".venv/bin/python", dir), [site(env)]);
});

test("a managed U project overrides inherited Python for static typing and honors an explicit selection", async t => {
  const dir = fixture(t);
  const python = require("../python").pythonPath;
  const projectRoot = path.join(dir, ".venv");
  const inherited = path.join(dir, "elsewhere");
  for (const prefix of [projectRoot, inherited]) {
    fs.mkdirSync(path.dirname(path.join(prefix, python)), { recursive: true });
    fs.writeFileSync(path.join(prefix, "pyvenv.cfg"), "");
    fs.writeFileSync(path.join(prefix, python), "", { mode: 0o755 });
  }
  fs.writeFileSync(path.join(dir, "u.toml"), '[package]\nname = "demo"\n');
  fs.writeFileSync(path.join(dir, "pyproject.toml"), '[project]\nname = "demo"\nversion = "0.1.0"\n');
  const source = "use torch\nlet x = torch.ones(2)\n";
  const env = { ...process.env, VIRTUAL_ENV: inherited };
  delete env.ULANG_PYTHON_ENV;
  delete env.ULANG_EPHEMERAL;
  const automatic = await server(t, dir, {}, env);
  assert.equal((await automatic.project(source)).interpreter, path.join(projectRoot, python));
  const interpreter = path.join(inherited, python);
  const explicit = await server(t, dir, { pythonInterpreter: interpreter }, env);
  assert.equal((await explicit.project(source)).interpreter, interpreter);
});

test("source inference, UTF-16, aliases, a real definition, diagnostics and no interpreter execution", async t => {
  const dir = fixture(t);
  const env = path.join(dir, ".venv");
  const site = path.join(env, "lib", "python3.13", "site-packages");
  const interpreter = path.join(env, "bin", "python");
  const marker = path.join(dir, "executed");
  fs.mkdirSync(site, { recursive: true });
  fs.mkdirSync(path.dirname(interpreter));
  fs.writeFileSync(interpreter, '#!/bin/sh\n: > "' + marker + '"\n', { mode: 0o755 });
  assert.deepEqual(await packagePaths(interpreter, dir), [fs.realpathSync(site)]);
  const file = path.join(site, "predict.py");
  const program = [
    "from pathlib import Path", "Path(" + JSON.stringify(marker) + ").touch()",
    "class Score:", "    def compute(self, x: int, *, scale: float = 1.0) -> float:",
    '        """Scale a score."""', "        return x * scale",
    "def make():", "    return Score()", ""
  ].join("\n");
  fs.writeFileSync(file, program);
  const { open, py, uri } = await bridge(t, dir, interpreter);
  const text = [
    "use predict as model", "let score = model.make()",
    "let answer = score.compute(4, scale: 2.0)",
    'let bad = score.compute("💡", extra: 1)',
    'print("🎨", score.missing)', "let missing = score.compute()", "score."
  ].join("\n");
  const a = await open(text);
  const binding = await a.query("hover", a.symbol(1, "score"));
  assert.equal(hintLabel(binding, "score"), ": Score");
  assert.match(await a.hover(2, "answer"), /float/);
  assert.match(await a.hover(2, "scale"), /float/);
  const methods = await a.completions(6, ".", 1);
  const compute = methods.find(i => i.label === "compute");
  assert.ok(compute);
  assert.match((await py.send("completionItem/resolve", compute)).documentation.value, /Scale a score/);
  const def = await a.query("definition", a.symbol(2, "compute"));
  assert.equal(def[0].uri, url(file));
  assert.equal(def[0].range.start.line, 3);
  assert.equal((await a.query("typeDefinition", a.symbol(1, "score")))[0].range.start.line, 2);
  const diag = await a.diagnostics();
  assert.ok(diag.some(([code, value]) => code === "reportAttributeAccessIssue" && value === "missing"), JSON.stringify(diag));
  assert.ok(diag.some(([code, value]) => code === "reportCallIssue" && value === "extra"), JSON.stringify(diag));
  assert.ok(diag.some(([, value]) => value === "score.compute()"));
  assert.ok(diag.every(([, value]) => !value.includes("__u_") && value !== "score."));
  const invalid = await open('use predict\nlet n = predict.make().compute("💡")\n');
  assert.deepEqual(await invalid.diagnostics(), [["reportArgumentType", '"💡"']]);
  const b = await open('use predict\nlet y = predict.make().compute(3, ');
  assert.ok((await b.completions(1, ", ", 2)).some(item => item.label === "scale="));
  assert.match((await b.signature(1, ", ", 2)).signatures[0].label, /scale: float/);
  assert.deepEqual(await b.diagnostics(), []);
  await py.update(url(file), program.replace("def compute(", "def preview("));
  const c = await open("use predict\nlet y = predict.make().");
  assert.ok((await c.completions(1, ").", 2)).some(i => i.label === "preview"));
  assert.equal(fs.existsSync(marker), false);
  assert.equal(fs.existsSync(path.join(dir, "__ulang_test.py")), false);
  assert.ok(py.documents.has(uri));
});

test("Pyright resolves overloads, generics, grouped imports, nested calls and flow through U", async t => {
  const dir = fixture(t);
  const stub = path.join(dir, "tools.pyi");
  fs.writeFileSync(stub, [
    "from typing import TypeVar, Generic, overload",
    "T = TypeVar('T')",
    "class Box(Generic[T]):",
    "    def __init__(self, value: T) -> None: ...",
    "    def get(self) -> T: ...",
    "class Item:",
    "    def describe(self, prefix: str = ...) -> str: ...",
    "@overload", "def load(value: int) -> Item: ...",
    "@overload", "def load(value: str) -> list[Item]: ...",
    "def pair() -> tuple[Item, str]: ...",
    "def combine(left: Item, right: Item) -> Item: ...", ""
  ].join("\n"));
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  const source = [
    "use tools.{Box as Holder, load, pair, combine}",
    "let entry = Holder(load(1)).get()",
    'let records = load("training")',
    "let first = records[0]",
    "let (left, right) = pair()",
    "for row in records { print(row.describe()) }",
    "fn wrapper() -> any { load(2) }",
    "let wrapped = wrapper()",
    'let joined = combine(load(1), load("training")[0])',
    "let names = [item.describe() for item in records]",
    "wrapped.de"
  ].join("\n");
  const a = await open(source);
  for (const [line, name] of [[1, "entry"], [3, "first"], [4, "left"], [5, "row"], [7, "wrapped"], [8, "joined"]]) {
    assert.match(await a.hover(line, name), /: Item$/, a.data.text);
  }
  assert.match(await a.hover(2, "records"), /list\[Item\]/);
  assert.match(await a.hover(4, "right"), /: str$/);
  assert.match(await a.hover(9, "names"), /list\[str\]/);
  assert.match((await a.signature(8, "training")).signatures[0].label, /value:/);
  const inner = await a.signature(8, "1");
  assert.match(inner.signatures[0].label, /value:/);
  const outer = await a.signature(8, ", ", 2);
  assert.match(outer.signatures[0].label, /right: Item/);
  assert.equal(outer.signatures[0].activeParameter ?? outer.activeParameter, 1);
  assert.ok((await a.completions(10, ".de", 3)).some(i => i.label === "describe"));
  const imported = await a.query("definition", a.symbol(0, "Holder"));
  assert.equal(imported[0].uri, url(stub));
  const b = await open([
    "use python", 'let pkg = python.import_module("tools")',
    "let entry = pkg.load(1)", "entry."
  ].join("\n"));
  assert.match(await b.hover(2, "entry"), /: Item$/);
  assert.ok((await b.completions(3, ".", 1)).some(i => i.label === "describe"));
});

test("real PyTorch and NumPy types follow chained U calls and indexing", {
  skip: !process.env.ULANG_PYTHON_TEST_ENV && "Set ULANG_PYTHON_TEST_ENV to the scientific venv"
}, async t => {
  const dir = fixture(t);
  const interpreter = path.join(process.env.ULANG_PYTHON_TEST_ENV, require("../python").pythonPath);
  const { open } = await bridge(t, dir, interpreter);
  const text = [
    "use torch as t", "use numpy as np", "use torch.nn.Linear as Dense",
    "let x = t.tensor([1.0, 2.0], dtype: t.float32)",
    "let avg = x.relu().mean()",
    "let layer = Dense(2, 3)",
    "let array = np.array([1.0, 3.0])",
    "let transposed = array.reshape((2, 1)).T",
    "let sample = x[0]", "let weights = layer.weight",
    "avg.", "transposed."
  ].join("\n");
  const a = await open(text);
  for (const [line, name] of [[3, "x"], [4, "avg"], [8, "sample"]]) {
    assert.match(await a.hover(line, name), /: Tensor$/, a.data.text);
  }
  assert.match(await a.hover(5, "layer"), /Linear/);
  assert.match(await a.hover(9, "weights"), /Parameter|Tensor/);
  assert.match(await a.hover(7, "transposed"), /ndarray/i);
  assert.ok((await a.completions(10, ".", 1)).some(item => item.label === "backward"));
  assert.ok((await a.completions(11, ".", 1)).some(item => item.label === "reshape"));
  assert.match((await a.signature(3, "dtype")).signatures[0].label, /dtype/);
  assert.deepEqual(await a.diagnostics(), []);
  const annotated = await open([
    "use torch as t", "use torch.nn.Linear", "let net = Linear(2, 3)",
    "let y: t.Tensor = net(t.ones((1, 2)))",
    "if net.weight.grad != () { print(net.weight.grad.shape) }", "y."
  ].join("\n"));
  assert.match(await annotated.hover(3, "y"), /: Tensor$/, annotated.data.text);
  assert.ok((await annotated.completions(5, ".", 1)).some(i => i.label === "backward"));
  assert.deepEqual(await annotated.diagnostics(), []);
  const inference = await open([
    "use torch", "@torch.no_grad()",
    "fn transform(x: torch.Tensor) -> torch.Tensor { x.square() }",
    "let out = transform(torch.tensor([2.0], requires_grad: true))", "out."
  ].join("\n"));
  assert.match(await inference.hover(1, "no_grad"), /no_grad/);
  assert.match(await inference.hover(3, "out"), /: Tensor$/, inference.data.text);
  assert.ok((await inference.completions(4, ".", 1)).some(i => i.label === "requires_grad"));
  assert.deepEqual(await inference.diagnostics(), []);
});

test("Python values cross public U wrappers, retain U signatures and follow unsaved dependencies", async t => {
  const dir = fixture(t);
  const factory = path.join(dir, "factory.u");
  fs.writeFileSync(factory, [
    "use pathlib.Path", 'pub fn make() -> any { Path(".") }',
    'fn hidden() -> any { Path("private") }', ""
  ].join("\n"));
  fs.writeFileSync(path.join(dir, "service.u"), "use factory\npub fn path() -> any { factory.make() }\n");
  const { open, rpc } = await bridge(t, dir, path.join(dir, "no-python"));
  const source = [
    "use service.path as load", "use factory", "let a = load()", "let b = factory.make()", "a."
  ].join("\n");
  const a = await open(source);
  assert.match(await a.hover(2, "a"), /Path/);
  assert.match(await a.hover(3, "b"), /Path/);
  assert.equal(a.data.dependencies.length, 2);
  assert.equal(a.map.slot(cursor(source, 2, ")")), undefined, "U handles its own calls");
  assert.ok((await a.completions(4, ".", 1)).some(i => i.label === "suffix"));
  await rpc.sendNotification("textDocument/didOpen", {
    textDocument: { uri: url(factory), languageId: "u", version: 1,
      text: "use datetime.date\npub fn make() -> any { date.today() }\n" }
  });
  const b = await open(source);
  assert.match(await b.hover(2, "a"), /date/, b.data.text);
  assert.ok((await b.completions(4, ".", 1)).some(i => i.label === "year"));
});

test("literal U subclass callbacks inherit Python APIs and constructor field types", async t => {
  const dir = fixture(t);
  fs.writeFileSync(path.join(dir, "models.pyi"), [
    "class Linear:", "    weight: float", "    def __call__(self, x: int) -> float: ...",
    "class Layer:", "    def train(self) -> None: ...", ""
  ].join("\n"));
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  const a = await open([
    "use python", "use models as nn",
    "fn init(model: nn.Layer) { model.linear = nn.Linear() }",
    "fn run(model: nn.Layer, x: int) -> any { model.linear(x) }",
    'let Model = python.subclass("Model", nn.Layer, {"__init__": init, "forward": python.as_function(run)})',
    "let model = Model()", "let y = model.forward(3)", "model.linear.", "model."
  ].join("\n"));
  assert.match(await a.hover(3, "linear"), /Linear/, a.data.text);
  assert.match(await a.hover(6, "y"), /float/);
  assert.ok((await a.completions(7, "linear.", 7)).some(item => item.label === "weight"));
  const names = (await a.completions(8, ".", 1)).map(item => item.label);
  for (const method of ["forward", "train", "linear"]) assert.ok(names.includes(method), method);
  assert.deepEqual(await a.diagnostics(), []);
});

test("block-local names, U-only identifiers, parentheses and unit keep the correct Python value", async t => {
  const dir = fixture(t);
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  fs.writeFileSync(path.join(dir, "nullable.pyi"), [
    "from pathlib import Path", "def optional(x: None) -> Path: ...", ""
  ].join("\n"));
  const a = await open([
    "use pathlib.Path",
    "use nullable",
    'let from = Path("model")',
    "if true { let from = 1", "print(from) }",
    "let check = nullable.optional(())",
    "let value = (from)."
  ].join("\n"));
  assert.equal(hintLabel(await a.query("hover", a.symbol(2, "from")), "from"), ": Path");
  assert.equal(a.map.symbol({ line: 4, character: 7 }), undefined, "U block-local variable stays native");
  assert.match(await a.hover(5, "check"), /Path/);
  assert.ok((await a.completions(6, ").", 2)).some(i => i.label === "suffix"));
  assert.deepEqual(await a.diagnostics(), []);
  const b = await open("use math\nlet x = math.sqrt(2.0)\nlet z = math.ceil(x).");
  assert.equal(b.data.text.split("__u_cursor").length, 2, "one cursor after a call");
  assert.ok((await b.completions(2, ").", 2)).some(i => i.label === "bit_length"));
});

test("the client drops an old response after edits, close, restart or lost trust", async () => {
  let changed, closed;
  const doc = { uri: { scheme: "file", fsPath: "/test.u", toString: () => "file:///test.u" }, languageId: "u", version: 1 };
  const workspace = {
    isTrusted: true, textDocuments: [doc], onDidOpenTextDocument() {},
    onDidChangeTextDocument(fn) { changed = fn; }, onDidCloseTextDocument(fn) { closed = fn; }
  };
  const vscode = { workspace, languages: { createDiagnosticCollection: () => ({ delete() {}, clear() {} }) } };
  const requests = [];
  const client = {
    isRunning: () => true, initializeResult: { capabilities: { experimental: { pythonProjection: 1 } } },
    sendRequest(method, params) {
      assert.equal(method, "u/pythonProjection");
      return new Promise(resolve => requests.push(() => resolve({ version: params.version, text: "", links: [] })));
    }
  };
  const analysis = createWorkspace(vscode, {
    client: () => client, settings: () => ({ pythonAnalysis: "pyright" }), output: { appendLine: assert.fail }
  });
  try {
    const stale = analysis.projection(doc);
    assert.equal(analysis.projection(doc), stale);
    doc.version++;
    changed({ document: doc, contentChanges: [{}] });
    const fresh = analysis.projection(doc);
    requests[1]();
    const record = await fresh;
    requests[0]();
    assert.equal(await stale, undefined);
    assert.ok(analysis.current(record));
    await analysis.reset();
    assert.ok(!analysis.current(record));
    const closing = analysis.projection(doc);
    doc.isClosed = true;
    closed(doc);
    requests[2]();
    assert.equal(await closing, undefined);
    doc.isClosed = false;
    workspace.isTrusted = false;
    assert.equal(analysis.projection(doc), undefined);
    assert.equal(requests.length, 3);
    workspace.isTrusted = true;
    client.initializeResult.capabilities.experimental = {};
    assert.equal(analysis.projection(doc), undefined);
  } finally {
    await analysis.reset();
  }
});

test("U import completion uses Pyright for packages and group members without promoting an unfinished site", async t => {
  const dir = fixture(t);
  fs.writeFileSync(path.join(dir, "local.ui"), "module local\nfn run() -> int\n");
  const { open, project, uri, rpc } = await bridge(t, dir, path.join(dir, "no-python"));
  const bare = await open("use math.");
  assert.ok((await bare.completions(0, ".", 1)).some(i => i.label === "sqrt"));
  assert.equal((await rpc.sendRequest("u/pythonStatus", { uri })).imports.length, 0);
  const partial = await open("use math.sq");
  assert.ok((await partial.completions(0, "sq", 2)).some(i => i.label === "sqrt"));
  const grouped = await open("use math.{sin, sq}");
  assert.ok((await grouped.completions(0, "sq", 2)).some(i => i.label === "sqrt"));
  const alias = await open("use math as m");
  assert.equal(alias.map.completion({ line: 0, character: 13 }, read("use math as m")), undefined);
  assert.equal(await project("use local."), null);
  assert.equal(await project("use python."), null);
});

function staticEditor(dir, rpc) {
  const uri = fsPath => ({ scheme: "file", fsPath, toString: () => url(fsPath) });
  const doc = { uri: uri(path.join(dir, "test.u")), languageId: "u", version: 1 };
  const client = {
    isRunning: () => true, initializeResult: { capabilities: { experimental: { pythonProjection: 1 } } },
    sendRequest: (method, params) => rpc.sendRequest(method, params)
  };
  let changed;
  const errors = [];
  const workspace = {
    isTrusted: true, textDocuments: [doc], getWorkspaceFolder: () => ({ uri: uri(dir) }),
    getConfiguration: () => ({ get: () => [] }),
    onDidOpenTextDocument() {}, onDidCloseTextDocument() {}, onDidChangeTextDocument(fn) { changed = fn; }
  };
  const vscode = {
    workspace,
    languages: { createDiagnosticCollection: () => ({
      clear() { errors.length = 0; }, delete() { errors.length = 0; },
      set(_, items) { errors.splice(0, errors.length, ...items); }
    }) },
    DiagnosticSeverity: { Error: 0, Warning: 1 },
    Diagnostic: class { constructor(range, message) { Object.assign(this, { range, message }); } },
    Range: class { constructor(line) { this.line = line; } }
  };
  const analysis = createWorkspace(vscode, {
    client: () => client, settings: () => ({ pythonAnalysis: "pyright", pythonDiagnostics: true }),
    output: { appendLine: assert.fail }
  });
  return { uri, doc, analysis, changed, errors };
}

test("syncing a missing package updates diagnostics, interpreter and members without editing U", async t => {
  const dir = fixture(t);
  const inherited = path.join(dir, "inherited");
  const venv = path.join(dir, ".venv");
  const executable = root => path.join(root, require("../python").pythonPath);
  const makeEnv = root => {
    fs.mkdirSync(path.dirname(executable(root)), { recursive: true });
    fs.writeFileSync(executable(root), "", { mode: 0o755 });
    fs.writeFileSync(path.join(root, "pyvenv.cfg"), "");
  };
  makeEnv(inherited);
  const env = { ...process.env, VIRTUAL_ENV: inherited };
  delete env.ULANG_EPHEMERAL;
  delete env.ULANG_PYTHON_ENV;
  fs.writeFileSync(path.join(dir, "u.toml"), '[package]\nname = "demo"\n');
  const { rpc, project } = await server(t, dir, {}, env);
  await project("use torch\nlet x = torch.ones(2)\nx.");
  const { doc, analysis, errors } = staticEditor(dir, rpc);
  try {
    const before = await analysis.projection(doc);
    await before.open();
    for (let i = 0; i < 100 && !errors.length; i++) await new Promise(resolve => setTimeout(resolve, 25));
    assert.ok(errors.some(e => e.code === "reportMissingImports" && e.message.includes(executable(inherited))));

    makeEnv(venv);
    fs.writeFileSync(path.join(dir, "pyproject.toml"), '[project]\nname = "demo"\nversion = "0.1.0"\n');
    const torch = path.join(venv, "lib", "python3.13", "site-packages", "torch");
    fs.mkdirSync(torch, { recursive: true });
    fs.writeFileSync(path.join(torch, "__init__.pyi"),
      "class Tensor:\n    def square(self) -> Tensor: ...\ndef ones(n: int) -> Tensor: ...\n");
    const marker = path.join(venv, ".ulang-updated");
    fs.writeFileSync(marker, "ready");
    const event = { type: 1, uri: url(marker) };
    await rpc.sendNotification("workspace/didChangeWatchedFiles", { changes: [event] });
    analysis.watched(event);
    const after = await analysis.projection(doc);
    const position = after.map.completion({ line: 2, character: 2 }).position;
    const list = await analysis.query(after, "completion", position);
    assert.notEqual(before.worker, after.worker);
    assert.equal(after.worker.interpreter, executable(venv));
    assert.ok(list.items.some(item => item.label === "square"));
    assert.ok(!errors.some(e => e.code === "reportMissingImports"));
  } finally {
    await analysis.reset();
  }
});

test("comment edits reuse Pyright answers and remap diagnostics, while a Python edit invalidates both", async t => {
  const dir = fixture(t);
  const source = path.join(dir, "data.py");
  fs.writeFileSync(source, "class Row:\n    def read(self) -> str: return 'hello'\n");
  const { rpc, project } = await server(t, dir);
  const base = "use data\nlet x = data.Row()\nx.unknown\nx.";
  let data = await project(base);
  const { uri, doc, analysis, changed, errors } = staticEditor(dir, rpc);
  async function check() {
    const record = await analysis.projection(doc);
    const position = record.map.completion({ line: doc.version + 2, character: 2 }).position;
    return { list: await analysis.query(record, "completion", position), record };
  }
  try {
    const first = await check();
    assert.ok(first.list.items.some(i => i.label === "read"));
    for (let i = 0; i < 100 && !errors.length; i++) await new Promise(resolve => setTimeout(resolve, 25));
    assert.equal(errors[0].range.line, 2);
    const prior = data;
    data = await project("# only a comment changed\n" + base);
    assert.equal(data.text, prior.text);
    doc.version++;
    changed({ document: doc, contentChanges: [{}] });
    const second = await check();
    assert.equal(second.record.state.sequence, first.record.state.sequence);
    assert.equal(second.list, first.list);
    assert.equal(errors[0].range.line, 3);
    const py = { uri: uri(source), languageId: "python", getText: () => "class Row:\n    def fresh(self): return 1\n" };
    changed({ document: py, contentChanges: [{}] });
    const updated = await check();
    assert.notEqual(updated.record.state.sequence, first.record.state.sequence);
    assert.ok(updated.list.items.some(i => i.label === "fresh"));
    assert.ok(!updated.list.items.some(i => i.label === "read"));
    py.isClosed = true;
    changed({ document: py, contentChanges: [{}] });
    assert.ok((await check()).list.items.some(i => i.label === "read"));
    fs.writeFileSync(source, "class Row:\n    def disk(self): return 1\n");
    analysis.watched({ type: 2, uri: url(source) });
    assert.ok((await check()).list.items.some(i => i.label === "disk"));
    const stub = path.join(dir, "data.pyi");
    fs.writeFileSync(stub, "class Row:\n    def typed(self) -> str: ...\n");
    analysis.watched({ type: 1, uri: url(stub) });
    assert.ok((await check()).list.items.some(i => i.label === "typed"));
    fs.unlinkSync(stub);
    analysis.watched({ type: 3, uri: url(stub) });
    assert.ok((await check()).list.items.some(i => i.label === "disk"));
  } finally {
    await analysis.reset();
  }
});

test("parameter, nested and return annotations navigate independently to the Python declaration", async t => {
  const dir = fixture(t);
  const file = path.join(dir, "arrays.pyi");
  fs.writeFileSync(file, "class Tensor:\n    def detach(self) -> Tensor: ...\n");
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  const source = [
    "use arrays as a", "fn copy(x: a.Tensor) -> a.Tensor { x.detach() }",
    "fn first(xs: [a.Tensor]) -> a.Tensor { xs[0] }",
    "fn apply(op: fn(a.Tensor) -> a.Tensor, x: a.Tensor) -> any { op(x) }",
    "let y: a.Tensor = a.Tensor()", "let z = apply(copy, y)", "z."
  ].join("\n");
  const a = await open(source);
  const types = a.map.links.filter(link => link.role === "type");
  assert.equal(types.length, 8, a.data.text);
  for (const link of types) {
    assert.equal(read(source)(link.start, link.end), "Tensor");
    const locations = await a.query("definition", link.position);
    assert.equal(locations[0].uri, url(file));
    assert.equal(locations[0].range.start.line, 0);
  }
  assert.match(await a.hover(4, "y"), /Tensor/);
  assert.match(await a.hover(5, "z"), /Tensor/);
  assert.ok((await a.completions(6, ".", 1)).some(i => i.label === "detach"));
  assert.deepEqual(await a.diagnostics(), []);
});

test("a missing module maps once to its shared import in U", async t => {
  const dir = fixture(t);
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  const grouped = await open("use missing_u_fixture.{alpha, beta}\nlet n = alpha(beta)\n");
  assert.deepEqual(await grouped.diagnostics(), [["reportMissingImports", "missing_u_fixture"]]);
  const single = await open("use missing_u_fixture as absent\nlet y = absent.call()\n");
  assert.deepEqual(await single.diagnostics(), [["reportMissingImports", "missing_u_fixture"]]);
});

test("Pyright infers the elements of dynamic U tuple and array results across modules", async t => {
  const dir = fixture(t);
  fs.writeFileSync(path.join(dir, "dataset.u"), [
    "use pathlib.Path", "use datetime.date",
    'pub fn pair() -> (any, any) { (Path("data"), date.today()) }',
    'pub fn files() -> [any] { [Path("x"), Path("y")] }', ""
  ].join("\n"));
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  const a = await open([
    "use dataset.{pair, files}", "let (file, stamp) = pair()", "let first = files()[0]",
    "file.", "stamp.", "first."
  ].join("\n"));
  assert.match(await a.hover(1, "file"), /Path/, a.data.text);
  assert.match(await a.hover(1, "stamp"), /date/);
  assert.match(await a.hover(2, "first"), /Path/);
  for (const [line, name] of [[3, "suffix"], [4, "year"], [5, "parent"]]) {
    assert.ok((await a.completions(line, ".", 1)).some(item => item.label === name), name);
  }
  assert.deepEqual(await a.diagnostics(), []);
});

test("Python types survive U bridge operations, context callbacks and iterator pipelines", async t => {
  const dir = fixture(t);
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  const source = [
    "use python as py", "use pathlib.Path", "use contextlib.nullcontext",
    'let file = py.keep(Path("data/x"))', 'let folder = py.get_raw(file, "parent")',
    "let values = py.list([folder])", "let one = py.item_raw(values, 0)",
    "let raw = py.call_raw(one.resolve)", "let converted = py.convert(raw)",
    "let it = py.iter_raw(values)", "let item = py.next(it)", "let first = next(iter(values))",
    "let flattened = collect(iter(values))[0]",
    "let within = py.with_context(nullcontext(file), |ctx: any| ctx)",
    "for (i, child) in enumerate(values) { print(child.name) }",
    "let pairs = zip(values, values)", "let (left, right) = next(pairs)",
    'let no = py.get(file, "typo")', "converted."
  ].join("\n");
  const a = await open(source);
  for (const [line, name] of [[3, "file"], [4, "folder"], [6, "one"], [7, "raw"], [8, "converted"],
    [10, "item"], [11, "first"], [12, "flattened"], [13, "within"], [14, "child"], [16, "right"]]) {
    assert.match(await a.hover(line, name), /Path/, name + "\n" + a.data.text);
  }
  assert.match(await a.hover(4, "parent"), /Path/);
  assert.equal(a.map.slot(cursor(source, 7, "one")), undefined);
  assert.ok((await a.completions(18, ".", 1)).some(item => item.label === "suffix"));
  assert.deepEqual(await a.diagnostics(), [["reportAttributeAccessIssue", "typo"]]);
  const shadow = await open([
    "use pathlib.Path", "use python as py",
    'fn read(py: any) -> any { py.keep(Path("a")) }',
    'fn iter(xs: any) -> int { 4 }', 'let n = iter([Path("b")])'
  ].join("\n"));
  assert.match(shadow.data.text, /return py\.keep\(/);
  assert.equal(shadow.map.symbol({ line: 4, character: 4 }), undefined);
});

test("context flows into U lambdas and Python results flow through U generic calls", async t => {
  const dir = fixture(t);
  fs.writeFileSync(path.join(dir, "tasks.pyi"), [
    "from pathlib import Path", "from typing import Callable, TypeVar", 'T = TypeVar("T")',
    "def transform(fn: Callable[[Path], T]) -> T: ...", ""
  ].join("\n"));
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  const source = [
    "use tasks", "use pathlib.Path", "fn keep(x: any) -> any { x }", "fn identity<T>(v: T) -> T { v }",
    'let file = keep(Path("f"))', "let object = identity(file)", "let entries = [object]",
    "let first = collect(map(|entry: any| entry.parent, entries))[0]",
    "let parent = tasks.transform(|row: any| row.parent)",
    "let missing = tasks.transform(|row: any| row.typo)", "object."
  ].join("\n");
  const a = await open(source);
  for (const [line, name] of [[4, "file"], [5, "object"], [7, "first"], [7, "entry"],
    [8, "parent"], [8, "row"], [8, "row.parent"]]) {
    assert.match(await a.hover(line, name), /Path/, name + "\n" + a.data.text);
  }
  for (const [line, word, offset] of [[7, "entry.", 6], [8, "row.", 4], [10, ".", 1]]) {
    assert.ok((await a.completions(line, word, offset)).some(item => item.label === "suffix"), word);
  }
  assert.deepEqual(await a.diagnostics(), [["reportAttributeAccessIssue", "typo"]]);
  assert.equal(a.map.slot(cursor(source, 5, "file")), undefined);
});

test("chained literal Python imports are static even when no U module binding is introduced", async t => {
  const dir = fixture(t);
  const { open, project } = await bridge(t, dir, path.join(dir, "no-python"));
  const a = await open([
    "use python as py", 'let data = py.import_module("pathlib").Path("x")',
    'fn today() -> any { py.import_module("datetime").date.today() }',
    "let stamp = today()", "data.", "stamp."
  ].join("\n"));
  assert.match(await a.hover(1, "data"), /Path/);
  assert.match(await a.hover(3, "stamp"), /date/);
  assert.ok((await a.completions(4, ".", 1)).some(item => item.label === "suffix"));
  assert.ok((await a.completions(5, ".", 1)).some(item => item.label === "year"));
  assert.deepEqual(await a.diagnostics(), []);
  for (const name of ['"a;import nope"', '"..partial"', '"os\\nprint(1)"', 'name']) {
    assert.equal(await project("use python\nlet obj = python.import_module(" + name + ").method()\n"), null);
  }
});

test("workspace roots do not hide the Python module beside a U file", async t => {
  const root = fixture(t);
  const dir = path.join(root, "project", "scripts");
  fs.mkdirSync(dir, { recursive: true });
  const src = path.join(root, "project", "src");
  fs.mkdirSync(src);
  fs.writeFileSync(path.join(root, "project", "u.toml"), '[package]\nname = "project"\n');
  fs.writeFileSync(path.join(src, "shared.py"), "def flag() -> bool: return False\n");
  fs.writeFileSync(path.join(root, "local_adapter.py"), "def load() -> str: return 'root'\n");
  fs.writeFileSync(path.join(dir, "local_adapter.py"), "def load() -> int: return 123\n");
  const py = new Pyright({ root, directory: dir, interpreter: path.join(root, "missing") });
  t.after(() => py.dispose());
  await py.ready;
  const uri = url(path.join(dir, "__ulang_test.py"));
  const program = "import local_adapter, shared\nvalue = local_adapter.load()\nactive = shared.flag()\n";
  await py.update(uri, program);
  const type = async line => (await py.query(uri, "hover", { line, character: 0 })).contents.value;
  assert.match(await type(1), /: int$/);
  assert.match(await type(2), /: bool$/);
  await py.update(url(path.join(root, "local_adapter.py")), "def load() -> float: return 1.0\n");
  await py.update(url(path.join(src, "shared.py")), "def flag() -> str: return 'active'\n");
  await py.update(uri, program);
  assert.match(await type(1), /: int$/);
  assert.match(await type(2), /: str$/);
  await py.update(url(path.join(dir, "local_adapter.py")), "def load() -> bytes: return b'x'\n");
  await py.update(uri, program);
  assert.match(await type(1), /: bytes$/);
});

test("branch and loop assignments leave Python narrowing to Pyright", async t => {
  const dir = fixture(t);
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  const source = [
    "use pathlib.Path", "fn read(flag: bool, values: [int]) -> any {",
    '    let file: any = Path("x")', "    if flag { file = () } else { print(file.name) }",
    "    if file != () { print(file.suffix) }",
    '    let other: any = Path("y")', "    for i in values { other = () }",
    "    if other != () { print(other.parent) }", "    other", "}"
  ].join("\n");
  const a = await open(source);
  for (const [line, name] of [[3, "file.name"], [4, "file.suffix"], [7, "other.parent"]]) {
    assert.match(await a.hover(line, name), /Path/, a.data.text);
    assert.ok((await a.completions(line, name, name.indexOf(".") + 1)).some(i => i.label === "suffix"));
  }
  assert.deepEqual(await a.diagnostics(), []);
});

test("typed Python decorators transform U functions and values without evaluating a factory", async t => {
  const dir = fixture(t);
  fs.writeFileSync(path.join(dir, "hooks.pyi"), [
    "from typing import Callable", "from pathlib import Path",
    "def cache(limit: int) -> Callable[[Callable[[], int]], Callable[[], Path]]: ...",
    "def path_for(value: int) -> Path: ...", ""
  ].join("\n"));
  const { open } = await bridge(t, dir, path.join(dir, "no-python"));
  const source = [
    "use hooks as h", "@h.cache(4)", "fn load() -> int { 10 }",
    "let entry = load()", "@h.path_for", "let base = 3", "entry.", "base."
  ].join("\n");
  const a = await open(source);
  assert.match(await a.hover(1, "cache"), /limit: int/);
  assert.match((await a.signature(1, "4")).signatures[0].label, /limit: int/);
  assert.match(await a.hover(3, "entry"), /Path/, a.data.text);
  assert.match(await a.hover(5, "base"), /Path/);
  assert.ok((await a.completions(6, ".", 1)).some(i => i.label === "suffix"));
  assert.ok((await a.completions(7, ".", 1)).some(i => i.label === "suffix"));
  assert.deepEqual(await a.diagnostics(), []);
});
