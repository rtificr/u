// u-lsp and Pyright both use UTF-16. Only map spans the U server marked as
// Python-derived. In particular, never apply Python edits to a U document.
function compare(a, b) {
  return a.line - b.line || a.character - b.character;
}

function contains(outer, inner) {
  return compare(outer.start, inner.start) <= 0 && compare(outer.end, inner.end) >= 0;
}

const queries = new Set(["import", "binding", "value", "member", "attribute", "keyword", "type"]);
const checks = new Map([
  ["reportMissingImports", ["import"]],
  ["reportAttributeAccessIssue", ["member", "attribute", "type"]],
  ["reportOptionalMemberAccess", ["member"]],
  ["reportArgumentType", ["argument", "keyword", "call"]],
  ["reportCallIssue", ["keyword", "argument", "call", "member", "value"]],
  ["reportOptionalCall", ["member", "value", "call"]]
]);

class PythonMap {
  constructor(projection) {
    this.links = [];
    this.generated = new Map();
    this.lines = projection.text.split("\n");
    for (const [role, line, character, last, end, row, from, to] of projection.links) {
      const link = {
        role, start: { line, character }, end: { line: last, character: end },
        position: { line: row, character: from }, to
      };
      this.links.push(link);
      if (!this.generated.has(row)) this.generated.set(row, []);
      this.generated.get(row).push(link);
    }
  }

  at(point, accept) {
    let result;
    for (const link of this.links) {
      if (compare(link.start, point) > 0 || compare(link.end, point) < 0 || !accept(link)) continue;
      if (!result || contains(result, link)) result = link;
    }
    return result;
  }

  symbol(point) {
    const link = this.at(point, entry => queries.has(entry.role));
    if (!link || link.role !== "import" || link.start.line !== point.line ||
        link.end.character - link.start.character !== link.to - link.position.character) return link;
    // Dotted imports can map several tokens to one span.
    const delta = Math.min(point.character - link.start.character, link.to - link.position.character - 1);
    return { ...link, position: { line: link.position.line, character: link.position.character + Math.max(0, delta) } };
  }

  slot(point) {
    return this.at(point, entry => entry.role === "slot");
  }

  completion(point, read) {
    const link = this.at(point, entry => entry.role === "member" || entry.role === "type" ||
      (entry.role === "import" && entry.start.line === entry.end.line &&
        entry.end.character - entry.start.character === entry.to - entry.position.character) ||
      (["dot", "typeDot"].includes(entry.role) && compare(point, entry.end) === 0));
    if (link) {
      const offset = point.character - link.start.character;
      const position = { line: link.position.line, character: link.position.character + offset };
      const kind = ["dot", "member"].includes(link.role) ? "member" : link.role;
      return { kind, position };
    }
    const slot = this.slot(point);
    if (slot && /^\s*[\p{L}\p{N}_]*$/u.test(read(slot.start, point))) {
      return { kind: "keyword", position: slot.position };
    }
  }

  // Only accept a precise mapped token or argument. Pyright diagnostics about
  // generated syntax, unresolved U locals, missing stubs or recovery text do
  // not imply errors in the user's program.
  diagnostics(items) {
    const result = [];
    const seen = new Set();
    for (const { range, message, severity, code } of items) {
      const roles = checks.get(code);
      if (!roles || range.start.line !== range.end.line || internal(message)) continue;
      const line = this.generated.get(range.start.line);
      if (!line) continue;
      const exact = line.filter(l => l.position.character === range.start.character && l.to === range.end.character);
      const link = roles.map(role => exact.find(l => l.role === role)).find(Boolean);
      if (!link || compare(link.start, link.end) >= 0) continue;
      if (this.lines[range.start.line].slice(range.start.character, range.end.character).includes("__u_")) continue;
      const id = [code, link.start.line, link.start.character, message].join("\n");
      if (seen.has(id)) continue;
      seen.add(id);
      result.push({ range: link, code, message: display(message), severity });
    }
    return result;
  }
}

function display(value) {
  return value?.replace(/\b_u_local_\d+_(?=\w)/g, "");
}

function internal(value) {
  return /\b(?:__u_|_u_(?:export|scope|module)_\d+)/.test(value);
}

function hoverText(hover) {
  const text = display(hover?.contents?.value);
  if (text && !internal(text) && !/: (?:Unknown|Any|Unbound)(?: \| (?:Unknown|Any|Unbound))*$/.test(text)) return text;
}

// Presentation only. Pyright has no inlay-hint request. Reuse a plain-text
// hover's own label for an exact binding, without interpreting its annotation.
function hintLabel(hover, name) {
  const first = hoverText(hover)?.split("\n", 1)[0];
  const prefix = ["(variable) ", "(constant) "].map(tag => tag + name + ": ")
    .find(prefix => first?.startsWith(prefix));
  if (!prefix) return;
  const label = first.slice(prefix.length);
  if (!label || label.length > 110) return;
  return ": " + label;
}

function members(result, kind) {
  const items = Array.isArray(result) ? result : result?.items || [];
  return items.filter(({ label }) => kind === "keyword" ? /^[\p{L}_][\p{L}\p{N}_]*=$/u.test(label)
    : /^[\p{L}_][\p{L}\p{N}_]*$/u.test(label) && !internal(label) && !label.startsWith("_u_local_"));
}

module.exports = { PythonMap, hintLabel, hoverText, internal, members };
