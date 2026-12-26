const assert = require("node:assert/strict");
const { test } = require("node:test");
const { bundled, register } = require("../libraryDocs");

const source = "u://stdlib/core/prelude.u";
const target = "u://stdlib/core/array.u";
const anchor = target + "#L34,8";
const position = { line: 1, character: 4 };

function parse(value) {
  const url = new URL(value);
  return {
    scheme: url.protocol.slice(0, -1), authority: url.host, path: url.pathname,
    query: url.search.slice(1), fragment: url.hash.slice(1),
    with: ({ fragment }) => parse(value.split("#")[0] + (fragment ? "#" + fragment : "")),
    toString: () => value
  };
}

function fixture() {
  const calls = [];
  const workspace = { isTrusted: true };
  const add = (selector, provider) => {
    assert.deepEqual(selector, { scheme: "u", language: "u" });
    return provider;
  };
  const languages = {
    registerDocumentLinkProvider: add, registerDefinitionProvider: add,
    registerDeclarationProvider: add, registerHoverProvider: add
  };
  const client = {
    isRunning: () => true,
    async sendRequest(method, params, token) {
      calls.push({ method, params, token });
      if (method === "textDocument/hover") return { contents: "Returns the number of elements." };
      if (method === "textDocument/documentLink") {
        return [{ target: anchor }, { target: "command:example" }, { target: "u://other/core/array.u" }];
      }
      return [{ uri: target }, { uri: "file:///tmp/other.u" }, { uri: "python://u/science" }];
    },
    protocol2CodeConverter: {
      asHover: response => response.contents,
      asDocumentLinks: links => links.map(l => l.target),
      asDefinitionResult: locations => locations.map(l => l.uri),
      asDeclarationResult: locations => locations.map(l => l.uri)
    }
  };
  const state = { client, workspace, calls };
  const api = register({ languages, workspace, Uri: { parse } }, () => state.client);
  return Object.assign(state, ...api);
}

test("read-only library navigation uses the original source and only bundled destinations", async () => {
  const f = fixture();
  const token = { isCancellationRequested: false };
  const doc = { uri: parse(source + "#L1,1") };
  assert.deepEqual(await f.provideDocumentLinks(doc, token), [anchor]);
  assert.deepEqual(await f.provideDefinition(doc, position, token), [target]);
  assert.deepEqual(await f.provideDeclaration(doc, position, token), [target]);
  assert.equal(await f.provideHover(doc, position, token), "Returns the number of elements.");
  assert.deepEqual(f.calls.map(c => c.method), [
    "textDocument/documentLink", "textDocument/definition", "textDocument/declaration", "textDocument/hover"
  ]);
  assert.deepEqual(f.calls[0].params, { textDocument: { uri: source } });
  for (const call of f.calls.slice(1)) {
    assert.equal(call.token, token);
    assert.deepEqual(call.params, { textDocument: { uri: source }, position });
  }
  assert.ok(bundled(parse("u://stdlib/python/python.ui")));
});

test("other sources, cancelled requests and stale server responses cannot enter library navigation", async () => {
  const f = fixture();
  for (const value of [
    "file:///project/main.u", "python://u/bridge", "u://external/core/array.u", "u://stdlib/unrelated.u",
    "u://stdlib/python/user.ui", source + "?command=ignored", source + "#unsafe"
  ]) {
    assert.equal(await f.provideDocumentLinks({ uri: parse(value) }, {}), undefined, value);
  }
  const doc = { uri: parse(source) };
  assert.equal(await f.provideHover(doc, position, { isCancellationRequested: true }), undefined);
  f.workspace.isTrusted = false;
  assert.equal(await f.provideDefinition(doc, position, {}), undefined);
  assert.equal(f.calls.length, 0);
  f.workspace.isTrusted = true;
  const pending = f.provideDocumentLinks(doc, {});
  f.client = undefined;
  assert.equal(await pending, undefined);
});
