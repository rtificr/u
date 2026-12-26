import { canonicalPath, isCallable, resolve, signatures, type Catalog, type Item } from "./model";

export type Filter = "group" | "kind" | "effect";
export interface Query { q: string; group: string; kind: string; effect: string }

export const filterNames: Filter[] = ["group", "kind", "effect"];
export const emptyQuery: Query = { q: "", group: "", kind: "", effect: "" };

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
    return {
      item,
      fields: [item.name, item.id, item.alternateNames?.join(" "), item.group, item.kind, effects.join(" "), item.alias,
        signatures(item).concat(item.qualifiedSignatures ?? []).join("\n"), item.constructorSignature,
        item.implementations?.map(impl => impl.signature).join("\n"),
        item.summary, item.docs].map(value => canonicalPath(value || "").toLowerCase()),
    };
  });

  function ranked({ q, group, kind, effect }: Query): Item[] {
    const query = q.trim();
    // The same resolver handles inline links and direct paths, including the
    // distinction between a primitive type and its conversion function.
    const exact = query && !/\s/.test(query) ? resolve(query) : undefined;
    const call = /^[\p{L}\p{N}_.:]+\(\)$/u.test(query);
    const terms = canonicalPath(query).toLowerCase().split(/\s+/).filter(Boolean).map(term => term.replace(/(\w)\(\)$/, "$1"));
    const found: {item: Item; score: number}[] = [];
    for (const {item, fields} of index) {
      if ((call && !isCallable(item)) || (group && item.group !== group) || (kind && item.kind !== kind)
          || (effect && !item.effects.includes(effect))) continue;
      let score = item === exact ? fields.length * 2 : 0;
      for (const term of terms) {
        const field = fields.findIndex(value => value.includes(term));
        if (field < 0) { score = -1; break; }
        score += fields.length - field;
        if (fields[field] === term) score += 8;
        else if (fields[field].startsWith(term)) score += 4;
      }
      if (score >= 0) found.push({item, score});
    }
    return found.sort((a, b) => b.score - a.score).map(match => match.item);
  }

  return { filters, fromHash, toHash, ranked };
}
