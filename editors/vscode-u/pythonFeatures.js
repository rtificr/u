// vscode-languageclient middleware. Keep U's provider for every unmapped
// position and never forward a Python command, workspace edit or text edit.
const { hintLabel, hoverText, internal, members } = require("./pythonMap");

function createFeatures(vscode, analysis, settings) {
  const origins = new WeakMap();
  const point = p => new vscode.Position(p.line, p.character);
  const range = link => new vscode.Range(point(link.start), point(link.end));
  const text = doc => (a, b) => doc.getText(new vscode.Range(point(a), point(b)));
  const plain = content => typeof content === "string" ? content : content?.value;
  const safeText = value => new vscode.MarkdownString().appendText(value);
  const title = item => typeof item.label === "string" ? item.label : item.label.label;

  async function complete(doc, pos, context, token, forward) {
    const native = forward(doc, pos, context, token);
    const record = await analysis.projection(doc);
    if (!record || token.isCancellationRequested) return native;
    const target = record.map.completion(pos, text(doc));
    if (!target) return native;
    const [local, result] = await Promise.all([
      native, analysis.query(record, target.kind === "keyword" ? "keywords" : "completion", target.position, token)
    ]);
    if (!result || !analysis.current(record)) return local;
    const items = members(result, target.kind);
    if (!items.length) return local;
    const suffix = doc.lineAt(pos.line).text.slice(pos.character).replace(/^[\p{L}\p{N}_]*/u, "");
    const parens = target.kind === "member" && settings().callSnippets && !/^\s*\(/.test(suffix);
    const key = target.kind === "keyword";
    const mapped = items.map(raw => {
      const name = key ? raw.label.slice(0, -1) : raw.label;
      const item = new vscode.CompletionItem(key ? name + ":" : name,
        key ? vscode.CompletionItemKind.Field : (raw.kind || 1) - 1);
      item.detail = raw.detail || (key ? "Python keyword argument" : "Python · Pyright");
      item.sortText = raw.sortText;
      item.filterText = name;
      if (key) item.insertText = /^\s*:/.test(suffix) ? name : name + ": ";
      else if (parens && [2, 3, 4, 7].includes(raw.kind)) {
        item.insertText = new vscode.SnippetString(name + "($1)$0");
        item.command = { title: "Parameter Hints", command: "editor.action.triggerParameterHints" };
      }
      origins.set(item, { raw, record, key });
      return item;
    });
    const labels = new Set(mapped.map(title));
    for (const item of Array.isArray(local) ? local : local?.items || []) {
      if (!labels.has(title(item))) mapped.push(item);
    }
    return new vscode.CompletionList(mapped, !!(local?.isIncomplete || result.isIncomplete));
  }

  async function resolve(item, token, forward) {
    const origin = origins.get(item);
    if (!origin) return forward(item, token);
    const { raw, record } = origin;
    if (origin.key || !analysis.current(record) || token.isCancellationRequested) return item;
    try {
      const detail = await record.worker.py.send("completionItem/resolve", raw, token);
      if (detail && analysis.current(record) && !token.isCancellationRequested) {
        const docs = plain(detail.documentation);
        if (docs) item.documentation = safeText(docs);
        if (detail.detail) item.detail = detail.detail;
      }
    } catch (error) {
      if (analysis.current(record) && !token.isCancellationRequested) analysis.log(error.message);
    }
    return item;
  }

  async function hover(doc, pos, token, forward) {
    const record = await analysis.projection(doc);
    const link = record?.map.symbol(pos);
    if (link) {
      const result = await analysis.query(record, "hover", link.position, token);
      const label = hoverText(result);
      if (label) {
        return new vscode.Hover(safeText(label), range(link));
      }
    }
    return forward(doc, pos, token);
  }

  function navigation(method) {
    return async (doc, pos, token, forward) => {
      const record = await analysis.projection(doc);
      const link = record?.map.symbol(pos);
      if (link) {
        const response = await analysis.query(record, method, link.position, token);
        const locations = [];
        for (const location of Array.isArray(response) ? response : [response]) {
          const uri = location?.uri || location?.targetUri;
          const span = location?.range || location?.targetSelectionRange;
          if (!uri || !span || uri === record.uri) continue;
          const file = vscode.Uri.parse(uri);
          if (file.scheme === "file" && /\.pyi?$/i.test(file.path) && !/\/__ulang_[\w-]+\.py$/.test(file.path)) {
            locations.push(new vscode.Location(file, range(span)));
          }
        }
        if (locations.length) return locations;
      }
      return forward(doc, pos, token);
    };
  }

  async function signatures(doc, pos, context, token, forward) {
    const record = await analysis.projection(doc);
    const slot = record?.map.slot(pos);
    if (slot) {
      const result = await analysis.query(record, "signatureHelp", slot.position, token);
      if (result?.signatures?.length && !result.signatures.some(s => internal(s.label) || s.label.includes("_u_local_"))) {
        const help = new vscode.SignatureHelp();
        help.activeSignature = result.activeSignature ?? 0;
        help.activeParameter = result.activeParameter ?? 0;
        for (const s of result.signatures) {
          const sig = new vscode.SignatureInformation(s.label, plain(s.documentation));
          sig.activeParameter = s.activeParameter;
          sig.parameters = (s.parameters || []).map(p =>
            new vscode.ParameterInformation(p.label, plain(p.documentation))
          );
          help.signatures.push(sig);
        }
        return help;
      }
    }
    return forward(doc, pos, context, token);
  }

  async function hints(doc, view, token, forward) {
    const [native, record] = await Promise.all([forward(doc, view, token), analysis.projection(doc)]);
    if (!record || token.isCancellationRequested || !analysis.current(record)) return native;
    const bindings = record.map.links.filter(link =>
      link.role === "binding" && view.contains(point(link.end))).slice(0, 80);
    const added = new Map();
    // Bound demand on the server so scrolling and editing take precedence.
    for (let start = 0; start < bindings.length; start += 4) {
      if (token.isCancellationRequested || !analysis.current(record)) return native;
      await Promise.all(bindings.slice(start, start + 4).map(async link => {
        if (!record.hints.has(link)) {
          const hover = await analysis.query(record, "hover", link.position, token);
          if (hover && analysis.current(record)) record.hints.set(link, hintLabel(hover, doc.getText(range(link))));
        }
        const label = record.hints.get(link);
        if (label) added.set(doc.offsetAt(point(link.end)),
          new vscode.InlayHint(point(link.end), label, vscode.InlayHintKind.Type));
      }));
    }
    if (!added.size || !analysis.current(record)) return native;
    return [...(native || []).filter(h =>
      h.kind !== vscode.InlayHintKind.Type || !added.has(doc.offsetAt(h.position))
    ), ...added.values()];
  }

  return {
    provideCompletionItem: complete, resolveCompletionItem: resolve, provideHover: hover,
    provideSignatureHelp: signatures, provideDefinition: navigation("definition"),
    provideDeclaration: navigation("declaration"), provideTypeDefinition: navigation("typeDefinition"),
    provideInlayHints: hints
  };
}

module.exports = { createFeatures };
