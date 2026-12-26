// Only navigation is useful in immutable bundled sources. Keep the language
// client's text synchronization, editing and Python middleware file-only.
function bundled(uri) {
  return uri.scheme === "u" && uri.authority === "stdlib" && !uri.query &&
    /^\/(?:core\/[a-z_]+\.u|python\/python\.ui)$/.test(uri.path) &&
    (!uri.fragment || /^L\d+,\d+$/.test(uri.fragment));
}

function register(vscode, getClient) {
  // VS Code document filters can match a scheme but not its authority.
  const selector = { scheme: "u", language: "u" };
  function validTarget(value) {
    try {
      return typeof value === "string" && bundled(vscode.Uri.parse(value, true));
    } catch {
      return false;
    }
  }

  async function query(doc, token, method, convert, position) {
    if (!bundled(doc.uri)) return;
    const client = getClient();
    const current = () => vscode.workspace.isTrusted && !doc.isClosed && !token.isCancellationRequested &&
      client === getClient() && client?.isRunning();
    if (!current()) return;
    const params = { textDocument: { uri: doc.uri.with({ fragment: "" }).toString() } };
    if (position) params.position = { line: position.line, character: position.character };
    const result = await client.sendRequest("textDocument/" + method, params, token);
    if (!current() || !result) return;
    if (method === "hover") return client.protocol2CodeConverter[convert](result);
    if (!Array.isArray(result)) return;
    const field = method === "documentLink" ? "target" : "uri";
    const links = result.filter(item => validTarget(item?.[field]));
    return client.protocol2CodeConverter[convert](links, token);
  }

  return [
    vscode.languages.registerDocumentLinkProvider(selector, {
      provideDocumentLinks: (doc, token) => query(doc, token, "documentLink", "asDocumentLinks")
    }),
    vscode.languages.registerDefinitionProvider(selector, {
      provideDefinition: (doc, pos, token) => query(doc, token, "definition", "asDefinitionResult", pos)
    }),
    vscode.languages.registerDeclarationProvider(selector, {
      provideDeclaration: (doc, pos, token) => query(doc, token, "declaration", "asDeclarationResult", pos)
    }),
    vscode.languages.registerHoverProvider(selector, {
      provideHover: (doc, pos, token) => query(doc, token, "hover", "asHover", pos)
    })
  ];
}

module.exports = { bundled, register };
