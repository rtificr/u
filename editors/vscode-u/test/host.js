const vscode = require("vscode");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

async function eventually(query, description = "the language service") {
  for (let i = 0; i < 100; i++) {
    const result = await query();
    if (result) return result;
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  assert.fail("Timed out waiting for " + description + ".");
}

// Keep Workspace Trust enabled. The generated folder and its profile are
// isolated by run-host.js and discarded once this test host exits.
async function trustFixture() {
  const folders = vscode.workspace.workspaceFolders || [];
  assert.equal(folders.length, 1);
  const root = folders[0].uri.fsPath;
  assert.equal(fs.realpathSync(root), fs.realpathSync(process.env.U_TEST_FIXTURE));
  if (!vscode.workspace.isTrusted) {
    const installed = vscode.extensions.all.find(e => e.packageJSON.name === "u-language");
    assert.ok(!installed?.isActive, "U must be inactive before the test workspace is trusted");
    let timer, listener;
    try {
      await new Promise((resolve, reject) => {
        timer = setTimeout(() => reject(new Error("Waiting for trust of " + root + " timed out.")), 90000);
        listener = vscode.workspace.onDidGrantWorkspaceTrust(resolve);
        vscode.commands.executeCommand("workbench.trust.manage").then(undefined, reject);
      });
    } finally {
      clearTimeout(timer);
      listener?.dispose();
    }
    await vscode.commands.executeCommand("workbench.action.closeActiveEditor");
  }
  return root;
}

async function checkRepl(root, document) {
  const before = new Set(vscode.window.terminals);
  const binary = process.platform === "win32" ? "ulang.exe" : "ulang";
  const cli = path.join(root, "target", "debug", binary);
  await vscode.commands.executeCommand("u.startRepl");
  const terminal = await eventually(() => vscode.window.terminals.find(t =>
    !before.has(t) && t.creationOptions.name === "U REPL"));
  try {
    const options = terminal.creationOptions;
    assert.equal(options.shellPath, cli);
    assert.deepEqual(options.shellArgs, ["repl"]);
    assert.equal(options.cwd, path.dirname(document.uri.fsPath));
    assert.equal(options.isTransient, true);
    assert.ok(await terminal.processId);
    terminal.sendText(":quit");
    const result = await eventually(() => terminal.exitStatus);
    assert.equal(result.code, 0);
  } finally {
    terminal.dispose();
  }
}

async function checkCancellation(root) {
  const execute = vscode.commands.executeCommand;
  const pending = execute("u.inspectPython", "cancel_fixture");
  await eventually(() => fs.existsSync(path.join(root, "cancel_fixture.started")), "the Python worker to start");
  await execute("u.cancelPythonInspection");
  assert.equal(await pending, undefined);
}

async function checkDeclarations(root) {
  const execute = vscode.commands.executeCommand;
  const doc = await vscode.workspace.openTextDocument(path.join(root, "declarations.u"));
  // Start while sample.u is active, then let the worker finish after a switch.
  const old = execute("u.inspectPython", "stale_fixture");
  await eventually(() => fs.existsSync(path.join(root, "stale_fixture.started")), "a pending inspection");
  await vscode.window.showTextDocument(doc);
  fs.writeFileSync(path.join(root, "stale_fixture.release"), "");
  assert.equal(await old, undefined, "A late inspection must not present results for the new editor");
  const action = async (line, live) => {
    const actions = await execute("vscode.executeCodeActionProvider", doc.uri, doc.lineAt(line).range);
    const id = live ? "u.inspectPythonLive" : "u.inspectPython";
    return actions.find(item => item.command?.command === id)?.command;
  };
  const member = async (line, name) => {
    const position = new vscode.Position(line, doc.lineAt(line).text.indexOf(".") + 1);
    const list = await execute("vscode.executeCompletionItemProvider", doc.uri, position, ".");
    return list?.items.some(item => item.label === name) === true;
  };
  const imported = pkg => fs.existsSync(path.join(root, pkg, "imported.flag"));
  const refresh = async () => {
    const result = await execute("u.refreshPython");
    assert.deepEqual(result.errors, []);
    for (const line of [0, 1]) {
      await eventually(() => action(line, true), "a live inspection action on " + doc.lineAt(line).text);
    }
    assert.equal(imported("declared_pkg") || imported("inline_pkg"), false);
  };

  await eventually(() => action(0, false));
  assert.equal(await member(2, "typed"), false, "Manual mode must wait for an explicit request");
  await refresh();
  await eventually(() => member(2, "typed"));
  await eventually(() => member(3, "typed"));
  assert.equal(await member(2, "dynamic"), false);

  // These fixture edits must invalidate metadata without executing the module.
  fs.appendFileSync(path.join(root, "declared_pkg", "__init__.pyi"), "def stub_only() -> int: ...\n");
  await eventually(async () => !(await action(0, true)), "a saved .pyi to invalidate declarations");
  await refresh();
  await eventually(() => member(2, "stub_only"));
  fs.writeFileSync(path.join(root, "inline_pkg", "py.typed"), "partial\n");
  await eventually(async () => !(await action(1, true)), "py.typed to invalidate declarations");
  await refresh();

  const live = await action(0, true);
  const [name, uri, version] = live.arguments;
  assert.equal(name, "declared_pkg");
  assert.equal(await execute(live.command, name, uri, version + 1), undefined);
  assert.equal(imported(name), false, "A stale action must never execute an import");
  const result = await execute(live.command, ...live.arguments);
  assert.deepEqual(result.inspected, [name]);
  assert.equal(imported(name), true);
  assert.equal(imported("inline_pkg"), false);
  await eventually(() => member(2, "dynamic"), "a live Python member");
  assert.ok(await member(2, "stub_only"), "Live metadata should retain declared members");
  assert.equal(await action(0, true), undefined);
  if (vscode.window.activeTextEditor?.document === doc) {
    await execute("workbench.action.closeActiveEditor");
  }
}

async function checkGroupedImports(root) {
  const execute = vscode.commands.executeCommand;
  const doc = await vscode.workspace.openTextDocument(path.join(root, "groups.u"));
  await vscode.window.showTextDocument(doc);
  const actions = async range => {
    const items = await execute("vscode.executeCodeActionProvider", doc.uri, range);
    return items.map(a => a.command).filter(c => c?.command === "u.inspectPython" || c?.command === "u.inspectPythonLive");
  };
  const inspect = async (command, module) => {
    assert.deepEqual(command.arguments, [module, doc.uri.toString(), doc.version, true]);
    const result = await execute(command.command, ...command.arguments);
    assert.deepEqual(result.errors, []);
    assert.deepEqual(result.inspected, [module]);
  };
  const first = doc.lineAt(0).range;
  await eventually(async () => (await actions(first)).length === 2, "both grouped math imports");
  const alias = new vscode.Range(0, 18, 0, 18);
  const choices = await actions(alias);
  assert.equal(choices.length, 1);
  await inspect(choices[0], "math.sin");
  const refresh = await eventually(async () => (await actions(first)).find(c =>
    c.title.startsWith("Refresh math.sin ")), "refresh for the selected branch");
  await inspect(refresh, "math.sin");
  assert.ok((await actions(first)).some(c => c.title.startsWith("Inspect math.cos ")));
  const branch = doc.lineAt(2).range;
  const [local] = await actions(branch);
  await inspect(local, "typed_tools.batches");
  await eventually(async () => (await actions(branch)).some(c => c.command === "u.inspectPythonLive"),
    "a live option on an aliased multiline import");
  assert.equal(fs.existsSync(path.join(root, "typed_tools", "batches.imported")), false);
  assert.ok((await actions(doc.lineAt(3).range)).some(c => c.title.startsWith("Inspect typed_tools.labels ")));
  await execute("workbench.action.closeActiveEditor");
}

async function checkSelection(root, extension) {
  const execute = vscode.commands.executeCommand;
  const dir = path.join(root, "project with spaces", "src");
  const file = path.join(dir, "selection.u");
  const imported = path.join(dir, "cell_input.imported");
  const doc = await vscode.workspace.openTextDocument(file);
  const editor = await vscode.window.showTextDocument(doc);
  const original = fs.readFileSync(file, "utf8");
  const lines = [
    "print(0)",
    "use cell_input",
    "print(1)",
    'let late: int = "wrong"',
    "use cell_input",
    "let score = cell_input.twice(21)",
    "score",
    "print(2)"
  ];
  try {
    assert.ok(await editor.edit(change => change.replace(
      new vscode.Range(doc.positionAt(0), doc.positionAt(original.length)), lines.join("\n")
    )));
    assert.ok(doc.isDirty);
    const run = async (start, end) => {
      // A local selection assignment can race the previous update returning
      // from the workbench. Wait for the actual selection before launching
      // the command, which deliberately rejects changes during discovery.
      const selection = new vscode.Selection(doc.lineAt(start).range.start, doc.lineAt(end).range.end);
      await vscode.window.showTextDocument(doc, { selection });
      await eventually(() => vscode.window.activeTextEditor === editor &&
        editor.selections.length === 1 && selection.isEqual(editor.selection), "the selected U source range");
      const result = await execute("u.runSelection");
      assert.ok(result, "The selected source should remain active during project discovery");
      assert.equal(result.cancelled, false);
      assert.ok(doc.isDirty, "Running a selection should never save the buffer");
      assert.equal(fs.readFileSync(file, "utf8"), original);
      return result;
    };
    const failed = await run(1, 3);
    assert.equal(failed.code, 1);
    assert.equal(failed.stdout, "");
    assert.match(failed.stderr, /selection\.u:4:/);
    assert.equal(fs.existsSync(imported), false, "A later type error should prevent even the import");
    const result = await run(4, 6);
    assert.equal(result.code, 0, result.stderr);
    assert.equal(result.stdout.trim(), "42");
    assert.equal(fs.existsSync(imported), true);

    // Read the active extension's own definitions so this verifies both
    // a source checkout and the extracted VSIX. VS Code expands and mirrors
    // the placeholders and decodes snippet backslashes before U sees them.
    const spec = extension.packageJSON.contributes.snippets.find(s => s.language === "u");
    const snippets = JSON.parse(fs.readFileSync(path.join(extension.extensionPath, spec.path), "utf8"));
    const checkSnippet = async (prefix, expanded, expected, example) => {
      const entry = Object.values(snippets).find(s => s.prefix === prefix);
      assert.ok(entry, "The installed extension must include " + prefix);
      const range = new vscode.Range(doc.positionAt(0), doc.positionAt(doc.getText().length));
      const snippet = new vscode.SnippetString(entry.body.join("\n"));
      if (example) snippet.appendText("\n" + example);
      assert.ok(await editor.insertSnippet(snippet, range));
      await execute("leaveSnippet");
      assert.ok(doc.getText().includes(expanded), doc.getText());
      const result = await run(0, doc.lineCount - 1);
      assert.equal(result.code, 0, result.stderr);
      assert.equal(result.stdout.trim(), expected);
    };
    await checkSnippet("uraw", "rf'''{metric}=(\\d+\\.\\d+)'''", "loss=(\\d+\\.\\d+)");
    await checkSnippet("uwithgroup", "source.read().split()) as (split, count),", "train 48");
    await checkSnippet("uufcs", 'Array::push(&words, "green")', "[red, blue, green]", "print(words)");
    await checkSnippet("uoption", "pendingCount.unwrapOr(0)", "3", "print(count)");
    await checkSnippet("ulabels", "map(str::toTrimmed).map(str::toLowercase)", "[red, blue]", "print(labels)");
    await checkSnippet("ustream", "lines.iter().filter(()).map(int).batched(2)", "[3, 0] [[7]]", "print(first, batches.collect())");
    await checkSnippet("ugenfn", "yield i, i * i", "[(0, 0), (1, 1)]", "print(samples(2).collect())");
    await checkSnippet("uyieldfrom", "right: [int]) -> Iterator<int>", "[7, 9]", "print(chain([], [7, 9]).collect())");
  } finally {
    // Only discard our unsaved text in the generated fixture.
    await vscode.window.showTextDocument(doc);
    await execute("workbench.action.files.revert");
    assert.equal(doc.getText(), original);
    await execute("workbench.action.closeActiveEditor");
  }
}

async function checkLibrary(root, config) {
  const execute = vscode.commands.executeCommand;
  const document = await vscode.workspace.openTextDocument(path.join(root, "library.u"));
  await vscode.window.showTextDocument(document);
  const uri = document.uri;
  const action = await eventually(async () => {
    const actions = await execute("vscode.executeCodeActionProvider", uri, document.lineAt(0).range);
    return actions.find(a => a.command?.command === "u.inspectPython");
  });
  assert.equal(action.command.arguments[0], "scoreboard");
  const inspected = await execute(action.command.command, ...action.command.arguments);
  assert.deepEqual(inspected.inspected, ["scoreboard"]);
  const member = async line => {
    const position = new vscode.Position(line, document.lineAt(line).text.indexOf(".") + 1);
    const list = await execute("vscode.executeCompletionItemProvider", uri, position, ".");
    return list?.items.find(item => item.label === "score");
  };
  const item = await eventually(() => member(1));
  assert.ok(item.insertText instanceof vscode.SnippetString, "Method completion should insert a call");
  assert.match(item.insertText.value, /score\(.*\$\{?1/);
  const existingCall = await eventually(() => member(2));
  assert.ok(!(existingCall.insertText instanceof vscode.SnippetString), "Avoid duplicate parentheses");
  const atScale = new vscode.Position(2, document.lineAt(2).text.indexOf("3)"));
  const help = await execute("vscode.executeSignatureHelpProvider", uri, atScale);
  const signature = help.signatures[help.activeSignature];
  assert.equal(signature.activeParameter ?? help.activeParameter, 1);
  assert.match(signature.label, /scale/);
  const docs = signature.parameters[1].documentation;
  assert.match(typeof docs === "string" ? docs : docs?.value || "", /Scale factor/);
  await config.update("completion.callSnippets", false, vscode.ConfigurationTarget.Workspace);
  await eventually(async () => {
    const plain = await member(1);
    return plain && !(plain.insertText instanceof vscode.SnippetString);
  });
  await config.update("completion.callSnippets", true, vscode.ConfigurationTarget.Workspace);
  const refreshed = await execute("u.refreshPython");
  assert.deepEqual(refreshed.inspected, ["scoreboard"]);
}

async function checkScientific(root, config) {
  const env = process.env.ULANG_PYTHON_TEST_ENV;
  if (!env) return;
  const prior = config.inspect("python.interpreter").workspaceValue;
  const executable = path.join(env, process.platform === "win32" ? "Scripts/python.exe" : "bin/python");
  const execute = vscode.commands.executeCommand;
  const doc = await vscode.workspace.openTextDocument(path.join(root, "scientific.u"));
  await vscode.window.showTextDocument(doc);
  try {
    await config.update("python.interpreter", executable, vscode.ConfigurationTarget.Workspace);
    await execute("u.restartLanguageServer");
    for (const [line, col, name] of [[5, 5, "backward"], [6, 5, "reshape"]]) {
      await eventually(async () => {
        const items = await execute("vscode.executeCompletionItemProvider", doc.uri, new vscode.Position(line, col), ".");
        return items?.items.some(item => item.label === name);
      }, name + " from the scientific environment");
    }
    const hover = await execute("vscode.executeHoverProvider", doc.uri, new vscode.Position(3, 4));
    assert.match(hover.flatMap(h => h.contents.map(item => item.value || item)).join("\n"), /Tensor/);
    const definitions = await execute("vscode.executeDefinitionProvider", doc.uri, new vscode.Position(5, 6));
    assert.ok(definitions.some(d => /[\\/]torch[\\/].*\.pyi?$/.test(d.uri.fsPath)));
    assert.ok(!vscode.languages.getDiagnostics(doc.uri).some(d => d.source === "U · Pyright"));
  } finally {
    await execute("workbench.action.closeActiveEditor");
    await config.update("python.interpreter", prior, vscode.ConfigurationTarget.Workspace);
  }
}

async function checkManifest(root) {
  const project = path.join(root, "project with spaces");
  const main = await vscode.workspace.openTextDocument(path.join(project, "src", "main.u"));
  await vscode.window.showTextDocument(main);
  const execute = vscode.commands.executeCommand;
  await execute("u.openManifest");
  const doc = vscode.window.activeTextEditor.document;
  assert.equal(doc.uri.fsPath, path.join(project, "u.toml"));
  const list = await execute("vscode.executeCompletionItemProvider", doc.uri, new vscode.Position(2, 0));
  assert.ok(list.items.some(i => i.label === "version" && i.insertText instanceof vscode.SnippetString));
  assert.ok(list.items.some(i => i.label === "[dependencies]"));
  const hover = await execute("vscode.executeHoverProvider", doc.uri, new vscode.Position(1, 1));
  assert.match(hover.flatMap(h => h.contents.map(item => item.value || item)).join("\n"), /lowercase/);
  assert.equal(doc.isDirty, false);
}

async function checkPyright(root, config) {
  const doc = await vscode.workspace.openTextDocument(path.join(root, "analysis.u"));
  await vscode.window.showTextDocument(doc);
  const uri = doc.uri;
  const execute = vscode.commands.executeCommand;
  const at = (line, word, delta = 0) => new vscode.Position(line, doc.lineAt(line).text.indexOf(word) + delta);
  const member = async name => {
    const list = await execute("vscode.executeCompletionItemProvider", uri, at(2, "compute"), ".");
    return list?.items.find(item => item.label === name);
  };
  const call = await eventually(() => member("compute"), "a member inferred from a Python function body");
  assert.ok(!(call.insertText instanceof vscode.SnippetString), "Keep the existing call parentheses");
  const hover = await execute("vscode.executeHoverProvider", uri, at(1, "score"));
  assert.match(hover.flatMap(h => h.contents.map(item => item.value || item)).join("\n"), /Score/);
  const hints = await execute("vscode.executeInlayHintProvider", uri, new vscode.Range(at(0, "use"), doc.lineAt(4).range.end));
  assert.ok(hints.some(h => h.label === ": Score"), "Pyright type on an unannotated U binding");
  const signature = await execute("vscode.executeSignatureHelpProvider", uri, at(2, "2.0"));
  assert.match(signature.signatures[0].label, /scale: float/);
  const keywords = await execute("vscode.executeCompletionItemProvider", uri, at(5, ")"));
  assert.ok(keywords?.items.some(i => i.label === "scale:" && i.insertText === "scale: "),
    "Use U keyword syntax when accepting Python argument names");
  const definition = await execute("vscode.executeDefinitionProvider", uri, at(2, "compute", 1));
  const pythonFile = path.join(root, "predict.py");
  assert.equal(definition[0].uri.fsPath, pythonFile);
  const type = await execute("vscode.executeTypeDefinitionProvider", uri, at(1, "score", 1));
  assert.equal(type[0].uri.fsPath, pythonFile);
  assert.equal(type[0].range.start.line, 2);
  const errors = () => vscode.languages.getDiagnostics(uri).filter(d => d.source === "U · Pyright");
  await eventually(() => errors().some(d => doc.getText(d.range) === '"💡"'), "a mapped argument diagnostic");
  assert.ok(errors().some(d => doc.getText(d.range) === "unknown"));
  const missing = errors().find(d => d.code === "reportMissingImports");
  assert.ok(missing);
  assert.equal(doc.getText(missing.range), "missing_u_fixture");
  assert.equal(missing.severity, vscode.DiagnosticSeverity.Information);
  const fixes = await execute("vscode.executeCodeActionProvider", uri, missing.range);
  assert.ok(fixes.some(item => item.command?.command === "u.selectPythonInterpreter"));
  const refresh = fixes.find(item => item.command?.command === "u.refreshPython")?.command;
  assert.deepEqual(refresh?.arguments, [{ staticOnly: true }]);
  for (const id of ["u.addPythonPackage", "u.syncPackages"]) {
    const fix = fixes.find(item => item.command?.command === id)?.command;
    assert.deepEqual(fix?.arguments, [{ sourceUri: uri.toString(), version: doc.version }]);
    assert.doesNotMatch(JSON.stringify(fix), /missing_u_fixture/);
  }
  assert.ok(!fixes.some(item => item.command?.command?.startsWith("u.inspectPython")));
  await config.update("python.diagnostics", false, vscode.ConfigurationTarget.Workspace);
  await eventually(() => !errors().length, "clearing Pyright diagnostics");
  await config.update("python.diagnostics", true, vscode.ConfigurationTarget.Workspace);
  await eventually(() => errors().length, "restoring Pyright diagnostics");
  const overlay = await vscode.workspace.openTextDocument(pythonFile);
  const change = new vscode.WorkspaceEdit();
  change.insert(overlay.uri, new vscode.Position(3, 0), "    def unsaved(self) -> int: return 3\n");
  assert.ok(await vscode.workspace.applyEdit(change));
  assert.ok(overlay.isDirty);
  await eventually(() => member("unsaved"), "an unsaved Python method");
  await vscode.window.showTextDocument(overlay);
  await execute("workbench.action.files.revert");
  await vscode.window.showTextDocument(doc);
  await eventually(async () => await member("compute") && !await member("unsaved"), "reverting a Python buffer");
  assert.equal(fs.existsSync(path.join(root, "predict.imported")), false, "Static analysis executed an import");

  const consumer = await vscode.workspace.openTextDocument(path.join(root, "consumer.u"));
  await vscode.window.showTextDocument(consumer);
  const offers = async name => {
    const items = await execute("vscode.executeCompletionItemProvider", consumer.uri, new vscode.Position(2, 4), ".");
    return items?.items.some(i => i.label === name);
  };
  await eventually(() => offers("compute"), "a Python return type across a U import");
  const helper = await vscode.workspace.openTextDocument(path.join(root, "helper.u"));
  const replace = new vscode.WorkspaceEdit();
  replace.replace(helper.uri, new vscode.Range(0, 0, 2, 0), 'use pathlib.Path\npub fn get() -> any { Path(".") }\n');
  assert.ok(await vscode.workspace.applyEdit(replace));
  await eventually(() => offers("suffix"), "a changed Python return type across an unsaved U import");
  await vscode.window.showTextDocument(helper);
  await execute("workbench.action.files.revert");
  await vscode.window.showTextDocument(consumer);
  await eventually(() => offers("compute"), "restoring the imported U function");
  return refresh;
}

async function checkCalls(root) {
  const doc = await vscode.workspace.openTextDocument(path.join(root, "calls.u"));
  await vscode.window.showTextDocument(doc);
  const execute = vscode.commands.executeCommand;
  const position = (line, word, offset = 0) =>
    new vscode.Position(line, doc.lineAt(line).text.indexOf(word) + offset);
  for (const [line, trigger] of [[1, ":"], [2, "."]]) {
    const start = position(line, "getOrInsert");
    const labels = await eventually(async () => {
      const list = await execute("vscode.executeCompletionItemProvider", doc.uri, start, trigger);
      const entries = list?.items.map(({label}) => typeof label === "string" ? label : label.label);
      return entries?.includes("getOrInsert") && entries;
    }, "camelCase completions after " + trigger);
    assert.ok(!labels.includes("get_or_insert") && !labels.includes("setdefault"));
    const afterOpen = position(line, "getOrInsert(", "getOrInsert(".length);
    const help = await execute("vscode.executeSignatureHelpProvider", doc.uri, afterOpen, "(");
    const signature = help?.signatures.find(s => s.label.includes("getOrInsert"));
    assert.match(signature?.label, /key: str, default: int.*-> int/);
    assert.equal(signature.label.includes("self:"), trigger === ":");
  }
  for (const [line, member, library] of [
    [1, "getOrInsert", "dict"], [2, "getOrInsert", "dict"], [3, "get_or_insert", "dict"],
    [4, "collect", "prelude"], [5, "unwrapOr", "option"],
  ]) {
    const defs = await execute("vscode.executeDefinitionProvider", doc.uri, position(line, member, 1));
    assert.ok(defs?.some(d => d.uri?.toString() === "u://stdlib/core/" + library + ".u"), member);
  }
}

exports.run = async function run() {
  const root = await trustFixture();
  const uri = vscode.Uri.file(path.join(root, "sample.u"));
  const document = await vscode.workspace.openTextDocument(uri);
  await vscode.window.showTextDocument(document, { preview: false });
  assert.equal(document.languageId, "u");
  assert.equal(vscode.workspace.isTrusted, true);
  const extension = vscode.extensions.all.find(e => e.packageJSON.name === "u-language");
  assert.ok(extension);
  await extension.activate();
  assert.equal(extension.isActive, true);
  const execute = vscode.commands.executeCommand;
  const completion = async () => {
    const list = await execute("vscode.executeCompletionItemProvider", uri, new vscode.Position(2, 11));
    return list?.items.find(item => item.label === "sqrt");
  };
  await eventually(async () => {
    const result = await execute("vscode.executeDocumentSymbolProvider", uri);
    return result?.some(symbol => symbol.name === "count");
  });
  const builtins = await vscode.workspace.openTextDocument(vscode.Uri.parse("u://stdlib/core/prelude.u"));
  assert.match(builtins.getText(), /fn print/);
  const related = builtins.getText().indexOf("@see Array.len");
  assert.ok(related >= 0);
  const lengthPosition = builtins.positionAt(related + "@see Array.".length);
  const relatedLinks = await execute("vscode.executeLinkProvider", builtins.uri);
  assert.ok(relatedLinks.some(link => link.range.contains(lengthPosition) &&
    link.target?.toString().startsWith("u://stdlib/core/array.u#L")));
  const relatedDefinitions = await execute("vscode.executeDefinitionProvider", builtins.uri, lengthPosition);
  assert.equal(relatedDefinitions[0].uri.toString(), "u://stdlib/core/array.u");
  const array = await vscode.workspace.openTextDocument(relatedDefinitions[0].uri);
  assert.equal(array.getText(relatedDefinitions[0].range), "len");
  await checkCalls(root);
  await vscode.window.showTextDocument(document);
  const config = vscode.workspace.getConfiguration("u");
  assert.equal(config.get("python.analysis"), "pyright");
  await eventually(completion, "math.sqrt from Pyright's bundled typeshed");
  await checkManifest(root);
  const oldRefresh = await checkPyright(root, config);
  await checkScientific(root, config);
  await vscode.window.showTextDocument(document);
  await config.update("python.analysis", "off", vscode.ConfigurationTarget.Workspace);
  await execute("u.restartLanguageServer");
  assert.equal(await completion(), undefined);
  await config.update("python.analysis", "inspection", vscode.ConfigurationTarget.Workspace);
  await execute("u.restartLanguageServer");
  assert.equal(await execute(oldRefresh.command, ...oldRefresh.arguments), undefined);
  assert.equal(await completion(), undefined);
  const inspection = await execute("u.inspectPython", "math");
  assert.deepEqual(inspection.inspected, ["math"]);
  assert.ok(await eventually(completion));
  const locations = await execute("vscode.executeDefinitionProvider", uri, new vscode.Position(2, 13));
  assert.equal(locations[0].uri.scheme, "python");
  const virtual = await vscode.workspace.openTextDocument(locations[0].uri);
  assert.match(virtual.getText(), /def sqrt/);

  await checkCancellation(root);
  await checkDeclarations(root);
  await checkGroupedImports(root);
  await checkLibrary(root, config);
  await checkSelection(root, extension);
  await vscode.window.showTextDocument(document);
  // The one-second limit belongs to slow_fixture. After a restart the
  // server has to inspect math again, with a fresh interpreter and cache.
  const limit = "python.inspectionTimeout";
  const priorLimit = config.inspect(limit).workspaceValue;
  try {
    await config.update(limit, 1, vscode.ConfigurationTarget.Workspace);
    const timeout = await execute("u.inspectPython", "slow_fixture");
    assert.match(timeout.errors[0], /timed out/);
  } finally {
    await config.update(limit, priorLimit, vscode.ConfigurationTarget.Workspace);
  }
  assert.equal(vscode.workspace.getConfiguration("u").inspect(limit).workspaceValue, priorLimit);
  await config.update("python.autoInspectImports", true, vscode.ConfigurationTarget.Workspace);
  await eventually(completion, "math.sqrt after enabling automatic inspection");
  const name = process.platform === "win32" ? "u-lsp.exe" : "u-lsp";
  await config.update("languageServer.path", path.join(root, "target", "debug", name), vscode.ConfigurationTarget.Workspace);
  const refreshed = await execute("u.inspectPython", "types");
  assert.deepEqual(refreshed.inspected, ["types"]);
  await eventually(completion, "math.sqrt after changing the language server path");

  await execute("u.restartLanguageServer");
  await eventually(completion, "math.sqrt after restarting the language server");

  const project = await vscode.workspace.openTextDocument(path.join(root, "project with spaces", "src", "main.u"));
  await vscode.window.showTextDocument(project);
  await checkRepl(root, project);
  async function task(command, options, expected = 0) {
    const finished = new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error(command + " timed out")), 15000);
      const listener = vscode.tasks.onDidEndTaskProcess(event => {
        if (event.execution.task.source !== "U") return;
        listener.dispose();
        clearTimeout(timeout);
        resolve(event.exitCode);
      });
    });
    await execute(command, options);
    assert.equal(await finished, expected, command);
  }
  for (const command of ["u.runFile", "u.showProjectInfo", "u.test"]) await task(command);

  // A project check should navigate to the exact location even in a closed
  // file under a path with spaces, then clear stale markers after the fix.
  const fixture = vscode.Uri.file(path.join(root, "project with spaces", "tests", "test.u"));
  const bad = 'print("🌱"); let n: int = "wrong"';
  const marker = () => vscode.languages.getDiagnostics(fixture).find(d => d.source === "ulang check");
  fs.writeFileSync(fixture.fsPath, "# broken fixture\n" + bad + "\n");
  await task("u.checkProject", undefined, 1);
  const diagnostic = await eventually(marker);
  assert.equal(diagnostic.range.start.line, 1);
  assert.equal(diagnostic.range.start.character, bad.indexOf('"wrong"'));
  fs.writeFileSync(fixture.fsPath, "assert(2 + 2 == 4)\n");
  await task("u.checkProject");
  await eventually(() => !marker());

  const stub = path.join(path.dirname(project.uri.fsPath), "demo", "adapter.ui");
  const generate = "u.generatePythonInterface";
  await config.update("python.interpreter", process.platform === "win32" ? "python" : "python3", vscode.ConfigurationTarget.Workspace);
  await config.update("python.inspectionTimeout", 30, vscode.ConfigurationTarget.Workspace);
  const local = { source: "static", module: "demo.offline" };
  const offline = path.join(path.dirname(stub), "offline.ui");
  await task(generate, { ...local, mode: "preview" });
  assert.equal(fs.existsSync(offline), false);
  await task(generate, { ...local, mode: "create" });
  assert.match(fs.readFileSync(offline, "utf8"), /fn normalize\(batch: float\) -> float/);
  await eventually(() => vscode.workspace.textDocuments.some(doc => doc.uri.fsPath === offline),
    "the statically generated interface to open");
  await vscode.window.showTextDocument(project);
  await task(generate, { source: "static", module: "demo.broken", mode: "create" }, 1);
  for (const name of ["broken.ui", "broken.imported", "offline.imported"]) {
    assert.equal(fs.existsSync(path.join(path.dirname(stub), name)), false, name + " should not exist");
  }
  const live = { source: "live", module: "demo.adapter" };
  await task(generate, { ...live, mode: "preview" });
  assert.equal(fs.existsSync(stub), false);
  await task(generate, { ...live, mode: "create" });
  const text = fs.readFileSync(stub, "utf8");
  assert.match(text, /module demo\.adapter/);
  assert.match(text, /fn train\(x: int, \/, \*, count: int = \.\.\.\) -> int/);
  await eventually(() => vscode.workspace.textDocuments.some(doc => doc.uri.fsPath === stub));
  await vscode.window.showTextDocument(project);
  await assert.rejects(execute(generate, { ...live, mode: "create" }), /Refusing to replace/);
  await assert.rejects(execute(generate, { source: "static", module: "../escape", mode: "create" }), /module name/);
  assert.equal(fs.readFileSync(stub, "utf8"), text);

  // A type stub describes a saved U module. The initializer must never run.
  const model = path.join(path.dirname(project.uri.fsPath), "scoring.u");
  fs.writeFileSync(model, 'let secret = "private"\nraise "must not execute"\n');
  const source = await vscode.workspace.openTextDocument(model);
  const editor = await vscode.window.showTextDocument(source, { preview: false });
  const exportTypes = "u.exportPythonTypeStub";
  await task(exportTypes, { mode: "preview" });
  assert.equal(fs.existsSync(path.join(path.dirname(model), "scoring.pyi")), false);
  const create = { mode: "create", module: "public_model" };
  const pyi = path.join(path.dirname(model), "public_model.pyi");
  assert.ok(await editor.edit(change => change.insert(new vscode.Position(0, 0),
    "pub fn score(x: int, /, *, scale: int = 2) -> int: x*scale\n")));
  assert.ok(source.isDirty);
  await task(exportTypes, create);
  assert.equal(source.isDirty, false);
  const typed = fs.readFileSync(pyi, "utf8");
  assert.match(typed, /def score\(x: [\w.]+, \/, \*, scale: [\w.]+ = \.\.\.\) -> [\w.]+:/);
  assert.doesNotMatch(typed, /secret|private|must not execute/);
  await eventually(() => vscode.workspace.textDocuments.some(doc => doc.uri.fsPath === pyi),
    "the generated Python stub to open");
  await vscode.window.showTextDocument(source);
  await assert.rejects(execute(exportTypes, create), /Refusing to replace/);
  await assert.rejects(execute(exportTypes, { mode: "create", module: "nested.name" }), /module name/);
  assert.equal(fs.readFileSync(pyi, "utf8"), typed);

  assert.equal(fs.existsSync(path.join(root, "cancel_fixture.finished")), false,
    "A cancelled worker continued running the module");
  const module = require(path.join(extension.extensionPath, "extension.js"));
  await module.deactivate();
  await module.deactivate();
  fs.writeFileSync(path.join(root, "verified"), "ok");
  console.log("Verified trust, cancellation, stale responses, declarations, live Python overlays, grouped import actions, snippets, parameter docs, static and live interfaces, Python stub export, settings, restart, REPL, unsaved selections, tasks and shutdown.");
};
