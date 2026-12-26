import { canonicalPath, isCallable, resolve, signatures, type Catalog, type ChainSignature, type Item } from "./model";

export type Filter = "group" | "kind" | "effect";
export interface Query { q: string; group: string; kind: string; effect: string }

export const filterNames: Filter[] = ["group", "kind", "effect"];
export const emptyQuery: Query = { q: "", group: "", kind: "", effect: "" };

const call = /^[\p{L}\p{N}_.:]+\(\)$/u;

// Accept a dot call with or without its receiver declaration. A single-line
// input can replace or remove the newline in a copied pair. See chains.rs.
export function matchingChains(item: Item, query: string): ChainSignature[] {
  if (!item.chainSignatures?.length || !query.includes(".")) return [];
  const text = query.trim().toLowerCase();
  const exact: ChainSignature[] = [];
  const partial: ChainSignature[] = [];
  for (const entry of item.chainSignatures) {
    const {receiver, signature} = entry;
    const target = text.startsWith(receiver.toLowerCase()) ? text.slice(receiver.length).trim() : text;
    const line = signature.toLowerCase();
    const form = target.startsWith(".") ? line.slice(line.indexOf(".")) : line;
    const path = form.split("(", 1)[0];
    if (target === form) exact.push(entry);
    else if (target.replace(/\(\)$/, "") === path || (target.startsWith(path) && form.startsWith(target)))
      partial.push(entry);
  }
  return exact.length ? exact : partial;
}

export function buildIndex({ reference: { items }, prefix }: Catalog) {
  const filters = filterNames.map(key => ({
    key,
    values: [...new Set(items.flatMap(item => key === "effect" ? item.effects : item[key]))].sort(),
  }));

  function fromHash(fragment: string): Query {
    const params = new URLSearchParams(fragment);
    const query = { ...emptyQuery, q: params.get("q") || "" };
    for (const {key, values} of filters) {
      const value = params.get(key);
      if (value && values.includes(value)) query[key] = value;
    }
    return query;
  }

  function toHash(query: Query): string {
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(query)) if (value) params.set(key, value);
    return "#" + prefix + "?" + params.toString();
  }

  // Index once. A typed name or signature wins over a mention in prose.
  const index = items.map(item => {
    const effects = [...item.effects];
    if (effects.includes("Mutates")) effects.push("mutation mutating in place");
    if (effects.includes("Predicate")) effects.push("boolean test");
    const names = [...(item.alternateNames ?? [])];
    if (item.group === "Prelude") names.push("prelude." + item.name);
    const forms = signatures(item).concat(item.qualifiedSignatures ?? []);
    if (item.constructorSignature) forms.push(item.constructorSignature);
    for (const impl of item.implementations ?? []) forms.push(impl.signature);
    const chains = item.chainSignatures?.flatMap(form => [form.receiver, form.signature]) ?? [];
    return {
      item,
      forms: forms.map(form => canonicalPath(form).toLowerCase()),
      fields: [item.name, item.id, names.join(" "), item.group, item.kind, effects.join(" "), item.alias,
        forms.concat(chains).join("\n"), item.summary, item.docs].map(value => canonicalPath(value || "").toLowerCase()),
    };
  });

  function ranked({ q, group, kind, effect }: Query): Item[] {
    const query = q.trim();
    // The same resolver handles inline links and direct paths, including the
    // distinction between a primitive type and its conversion function.
    const exact = query && !/\s/.test(query) ? resolve(query) : undefined;
    const callable = call.test(query);
    const normalized = canonicalPath(query).toLowerCase();
    const terms = (callable ? normalized.slice(0, -2) : normalized).split(/\s+/).filter(Boolean);
    const matches: Item[] = [];
    const found: {item: Item; score: number}[] = [];
    for (const {item, forms, fields} of index) {
      if ((callable && !isCallable(item)) || (group && item.group !== group) || (kind && item.kind !== kind)
          || (effect && !item.effects.includes(effect))) continue;
      // A valid path need not appear verbatim in the index. Keep complete
      // declarations ahead of partial matches such as div in floorDiv.
      if (item === exact) { matches.unshift(item); continue; }
      if (query && (forms.includes(normalized) || matchingChains(item, query).length)) {
        matches.push(item);
        continue;
      }
      let score = 0;
      for (const term of terms) {
        const field = fields.findIndex(value => value.includes(term));
        if (field < 0) { score = -1; break; }
        score += fields.length - field;
        if (fields[field] === term) score += 8;
        else if (fields[field].startsWith(term)) score += 4;
      }
      if (score >= 0) found.push({item, score});
    }
    return matches.concat(found.sort((a, b) => b.score - a.score).map(match => match.item));
  }

  return { filters, fromHash, toHash, ranked };
}
