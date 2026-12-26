// Keep this wire format aligned with Reference in crates/u-cli/src/doc.rs.
export interface ChainSignature {
  receiver: string;
  signature: string;
}

export interface Item {
  id: string;
  name: string;
  kind: string;
  group: string;
  signature: string;
  constructorSignature?: string;
  overloads?: string[];
  qualifiedSignatures?: string[];
  chainSignatures?: ChainSignature[];
  chainedFunctions?: string[];
  implementations?: { signature: string; methods: string[] }[];
  inferred?: boolean;
  intrinsic?: boolean;
  alternateNames?: string[];
  summary: string;
  docs: string;
  effects: string[];
  related: string[];
  alias?: string;
  source: { path: string; line: number; code: string };
}

export interface Reference {
  name: string;
  version: string;
  docs: string;
  items: Item[];
  overview?: string;
}

export class Catalog {
  readonly api = new Map<string, Item>();
  readonly groups = new Map<string, Item[]>();
  readonly children = new Map<string, Item[]>();
  readonly shortNames = new Map<string, Item | undefined>();

  constructor(readonly reference: Reference, readonly prefix: string) {
    for (const item of reference.items) {
      this.api.set(item.id, item);
      if (!this.groups.has(item.group)) this.groups.set(item.group, []);
      this.groups.get(item.group)!.push(item);
      this.addName(item.name, item);
      const dot = item.id.lastIndexOf(".");
      if (dot !== -1) {
        const parent = item.id.slice(0, dot);
        if (!this.children.has(parent)) this.children.set(parent, []);
        this.children.get(parent)!.push(item);
      }
    }
    // Legacy spellings resolve to their canonical page without adding rows
    // to the navigation index. A real declaration always wins.
    for (const item of reference.items) {
      for (const name of item.alternateNames ?? []) {
        if (!this.api.has(name)) this.api.set(name, item);
      }
    }
    // A unique suffix such as Reply::Value can name a project declaration
    // even when its full identifier begins with the package and module.
    for (const [id, item] of this.api) {
      for (let dot = id.indexOf("."); dot !== -1; dot = id.indexOf(".", dot + 1)) {
        this.addName(id.slice(dot + 1), item);
      }
    }
  }

  private addName(name: string, item: Item) {
    const conflict = this.shortNames.has(name) && this.shortNames.get(name) !== item;
    this.shortNames.set(name, conflict ? undefined : item);
  }

  scoped(name: string, scope: string): Item | undefined {
    if (this.api.has(name)) return this.api.get(name);
    while (scope) {
      const candidate = this.api.get(scope + "." + name);
      if (candidate) return candidate;
      scope = scope.includes(".") ? scope.slice(0, scope.lastIndexOf(".")) : "";
    }
  }
}

const embedded: Reference | null = JSON.parse(document.getElementById("std-data")!.textContent!);
export const primary = new Catalog(JSON.parse(document.getElementById("doc-data")!.textContent!), "");
export const library = embedded ? new Catalog(embedded, "std:") : undefined;
export const currentCatalog = () => library && location.hash.startsWith("#" + library.prefix) ? library : primary;
export const catalogOf = (item: Item) => library && library.api.get(item.id) === item ? library : primary;
export const itemHash = (item: Item) =>
  catalogOf(item).prefix + encodeURIComponent(item.id);
export const groupHash = (group: string) => currentCatalog().prefix + "/group-" + encodeURIComponent(group);
export const memberSlug = (item: Item) => item.kind + "." + item.name;
export const signatures = (item: Item) => [item.signature, ...(item.overloads ?? [])].filter(Boolean);
export const chainText = (form: ChainSignature) => form.receiver + "\n" + form.signature;
// Compact listings show both the type and how to construct it. A qualified
// search requests the explicit call form in place of the bound spelling.
export function listedSignatures(item: Item, explicit = false): string[] {
  if (explicit && item.qualifiedSignatures?.length) return item.qualifiedSignatures;
  const lines = signatures(item);
  if (item.constructorSignature) lines.push(item.constructorSignature);
  if (item.kind === "variant") {
    for (const line of item.qualifiedSignatures ?? []) if (!lines.includes(line)) lines.push(line);
  }
  return lines;
}
export const canonicalPath = (path: string) => path.replaceAll("::", ".");
export const isType = (item: Item) => ["class", "enum", "interface", "type"].includes(item.kind);
export const isCallable = (item: Item) =>
  item.kind === "function" || item.kind === "method" || !!item.constructorSignature ||
  (item.kind === "variant" && !!item.qualifiedSignatures?.some(line => line.includes("(")));
export const displayPath = (item: Item) =>
  item.qualifiedSignatures?.length ? item.id.replace(/\.([^.]+)$/, "::$1") : item.id;

export function ownerOf(item: Item): Item | undefined {
  const dot = item.id.lastIndexOf(".");
  return dot > 0 ? catalogOf(item).api.get(item.id.slice(0, dot)) : undefined;
}

// The two indexes stay separate so local declarations keep precedence and a
// project cannot shadow a link on a standard library page. See doc/links.rs.
export function resolve(text: string, context?: Item, short = true): Item | undefined {
  const item = lookup(text, context, short);
  return item && text.endsWith("()") && !isCallable(item) ? undefined : item;
}

function lookup(text: string, context: Item | undefined, short: boolean): Item | undefined {
  const catalog = context ? catalogOf(context) : currentCatalog();
  const builtin = library || primary;
  const path = canonicalPath(text);
  const name = path.replace(/\(\)$/, "");
  const scope = context?.id ?? catalog.reference.overview ?? "";
  if (catalog !== builtin) {
    const local = catalog.scoped(name, scope);
    if (local) return local;
    if (name.includes(".") && catalog.scoped(name.split(".")[0], scope)) return;
  }
  if (name !== path && builtin.api.has("prelude." + name)) return builtin.api.get("prelude." + name);
  const item = builtin.scoped(name, catalog === builtin ? scope : "");
  if (item) return item;
  if (name === "Some" || name === "None") return builtin.api.get("Option." + name);
  if (name === "Ok" || name === "Err") return builtin.api.get("Result." + name);
  if (name.startsWith("prelude.")) {
    const entry = builtin.api.get(name.slice("prelude.".length));
    if (entry?.group === "Prelude") return entry;
  }
  if (short) return catalog.shortNames.get(name);
}

export function announce(message: string): void {
  document.getElementById("status")!.textContent = message;
}
