const { test } = require("node:test");
const assert = require("node:assert/strict");
const { suggestions, describe, isManifest, register } = require("../manifest");
const pkg = require("../package.json");

function document(text, fsPath = "/project/u.toml") {
  const lines = text.split("\n");
  return {
    uri: { scheme: "file", fsPath }, languageId: "toml",
    lineAt: line => ({ text: lines[line] })
  };
}

function items(marked) {
  const [before, after] = marked.split("│");
  const lines = before.split("\n");
  return suggestions(document(before + (after || "")), { line: lines.length - 1, character: lines.at(-1).length });
}

test("manifest helpers are scoped to u.toml, including when another extension owns TOML files", () => {
  assert.ok(pkg.activationEvents.includes("onLanguage:toml"));
  assert.ok(!pkg.activationEvents.some(event => event.startsWith("workspaceContains:")));
  assert.ok(isManifest(document("")));
  for (const file of ["/project/pyproject.toml", "/project/U.toml", "/project/myu.toml"]) {
    assert.equal(isManifest(document("", file)), false);
    assert.deepEqual(suggestions(document("", file), { line: 0, character: 0 }), []);
  }
  assert.deepEqual(pkg.contributes.languages.find(lang => lang.id === "toml"),
    { id: "toml", filenames: ["u.toml"] });
  assert.ok(!pkg.contributes.grammars.some(grammar => grammar.language === "toml"));
  for (const id of ["u.addDependency", "u.removeDependency", "u.syncPackages", "u.addPythonPackage", "u.removePythonPackage"]) {
    const command = pkg.contributes.commands.find(c => c.command === id);
    assert.match(command.enablement, /isWorkspaceTrusted/);
    assert.match(command.enablement, /resourceFilename == u\.toml/);
  }
  const providers = [];
  const add = (filter, provider) => providers.push([filter, provider]);
  register({ languages: { registerCompletionItemProvider: add, registerHoverProvider: add } });
  assert.equal(providers.length, 2);
  assert.ok(providers.every(([filter]) => filter.scheme === "file" && filter.pattern === "**/u.toml"));
});

test("section templates respect closing brackets, existing keys, comments and unrelated tables", () => {
  assert.deepEqual(items("[").map(i => i.label), ["[package]", "[dependencies]", "[dev-dependencies]", "[workspace]", "[python]"]);
  const [header] = items("  [pac│]");
  assert.equal(header.insert, "[package]");
  assert.equal(header.start, 2);
  assert.equal(header.end, 7);
  const packageFields = items('[package]\nname = "demo"\n');
  assert.ok(!packageFields.some(item => item.label === "name"));
  for (const name of ["description", "license", "authors", "repository", "version"]) {
    assert.ok(packageFields.some(item => item.label === name), name);
  }
  assert.equal(items("[package]\nver")[0].insert, 'version = "${1:0.1.0}"');
  assert.equal(items("[package]\nversion = ")[0].insert, '"${1:0.1.0}"');
  assert.deepEqual(items("[unknown]\nver"), []);
  assert.deepEqual(items("[package]\n# na"), []);
  assert.deepEqual(items('[package]\nname = "foo'), []);
  assert.deepEqual(items("[package]\nna│me = 'existing'"), []);
  assert.deepEqual(items("[python]\n").filter(i => !i.label.startsWith("[")).map(i => i.label), ["auto-sync", "groups", "extras"]);
});

test("workspace snippets include relative members and leave exclusions optional", () => {
  assert.equal(items("[work│]")[0].insert, '[workspace]\nmembers = ["${1:packages/*}"]');
  assert.equal(items("[workspace]\nmem")[0].insert, 'members = ["${1:packages/*}"]');
  assert.equal(items('[workspace]\nmembers = ["packages/*"]\nexc')[0].insert, "exclude = [$0]");
  const doc = document('[workspace]\nmembers = ["packages/*"]\nexclude = []');
  assert.match(describe(doc, { line: 1, character: 1 }), /Member directories/);
  assert.match(describe(doc, { line: 2, character: 1 }), /omit/);
});

test("U dependency templates retain names and supply version, path, Git and alias tab stops", () => {
  for (const group of ["dependencies", "dev-dependencies"]) {
    const values = items("[" + group + "]\nmath = ").map(i => i.insert);
    assert.deepEqual(values, [
      '"${1:^1}"', '{ path = "${1:../library}" }',
      '{ git = "${1:https://example.org/library.git}", tag = "${2:v1.0.0}" }',
      '{ package = "${1:original-name}", version = "${2:^1}" }'
    ]);
    const declarations = items("[" + group + "]\nmy-lib");
    assert.ok(declarations.every(i => i.insert.startsWith("my-lib = ")));
    const empty = items("[" + group + "]\n");
    assert.ok(empty.some(i => i.insert === '${1:library} = { path = "${2:../library}" }'));
    assert.deepEqual(items("[" + group + "]\nlib = { path"), []);
  }
});

test("manifest hover explains fields without interpreting string contents or running commands", () => {
  const doc = document('[package]\nname = "x"\n[dependencies]\nlib = { git = "url", tag = "stable" }\n[python]\ngroups = ["dev"]');
  const hover = (line, character) => describe(doc, { line, character });
  assert.match(hover(0, 3), /src\/lib.u/);
  assert.match(hover(1, 1), /lowercase/);
  assert.match(hover(3, 2), /hyphens/);
  assert.match(hover(3, 9), /Git repository/);
  assert.match(hover(3, 21), /Git tag/);
  assert.equal(hover(3, 15), undefined);
  assert.match(hover(5, 0), /pyproject.toml/);
});
