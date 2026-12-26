// Keep this wire format aligned with Reference in crates/u-cli/src/doc.rs.
export interface Item {
  id: string;
  name: string;
  kind: string;
  group: string;
  signature: string;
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
  readonly shortNames = new Map<string, Item | undefined>();

  constructor(readonly reference: Reference, readonly prefix: string) {
    for (const item of reference.items) {
      this.api.set(item.id, item);
      if (!this.groups.has(item.group)) this.groups.set(item.group, []);
      this.groups.get(item.group)!.push(item);
      this.shortNames.set(item.name, this.shortNames.has(item.name) ? undefined : item);
    }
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
export const itemHash = (item: Item) =>
  (library && library.api.get(item.id) === item ? library.prefix : "") + encodeURIComponent(item.id);
export const groupHash = (group: string) => currentCatalog().prefix + "/group-" + encodeURIComponent(group);

export function ownerOf(item: Item): Item | undefined {
  const dot = item.id.lastIndexOf(".");
  return dot > 0 ? currentCatalog().api.get(item.id.slice(0, dot)) : undefined;
}

// The two indexes stay separate so local declarations keep precedence and a
// project cannot shadow a link on a standard library page. See doc/links.rs.
export function resolve(text: string, context?: Item, short = true): Item | undefined {
  const catalog = context
    ? library && library.api.get(context.id) === context ? library : primary
    : currentCatalog();
  const builtin = library || primary;
  const name = text.replace(/\(\)$/, "");
  const scope = context?.id ?? catalog.reference.overview ?? "";
  if (catalog !== builtin) {
    const local = catalog.scoped(name, scope);
    if (local) return local;
    if (name.includes(".") && catalog.scoped(name.split(".")[0], scope)) return;
  }
  if (name !== text && builtin.api.has("prelude." + name)) return builtin.api.get("prelude." + name);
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
