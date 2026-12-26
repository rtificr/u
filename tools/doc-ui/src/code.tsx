import { createSignal, For, onCleanup, type JSX } from "solid-js";
import { announce, displayPath, isCallable, isType, itemHash, ownerOf, resolve, signatures, type ChainSignature, type Item } from "./model";

export function Icon(props: { name: "link" | "copy" | "check" | "source" }) {
  return <svg aria-hidden="true"><use href={"#" + props.name + "-icon"} /></svg>;
}

const keywords = new Set(("as break class const continue else enum except extern finally fn for if impl " +
  "in interface let match mod module pub raise return try type use while with yield from").split(" "));

// Generic parameters can shadow documented types, including types belonging
// to an enclosing module. Avoid creating links to those unrelated items.
function parameters(text: string) {
  const names = new Set<string>();
  const header = text.match(/^\s*(?:pub\s+)?(?:class|enum|interface|type|fn\*?)\s+[\p{L}_][\p{L}\p{N}_]*\s*</u);
  if (!header) return names;
  let depth = 1;
  let first = true;
  for (const [token] of text.slice(header[0].length).matchAll(/->|[<>,()[\]]|[\p{L}_][\p{L}\p{N}_]*/gu)) {
    if (token === "->") continue;
    if ("<([".includes(token)) depth++;
    else if (">)]".includes(token)) {
      if (--depth === 0) break;
    } else if (depth === 1 && token === ",") first = true;
    else if (depth === 1 && first) {
      names.add(token);
      first = false;
    }
  }
  return names;
}

function highlight(text: string, item?: Item, linkName = false, implementation = false): JSX.Element {
  const tokens = /#[^\n]*|->|::|[rf]{0,2}(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|\b\d[\d_]*(?:\.[\d_]+)?(?:e[+-]?[\d_]+)?|[\p{L}_][\p{L}\p{N}_]*/giu;
  const nodes: JSX.Element[] = [];
  const generic = item ? parameters(text) : undefined;
  const owner = item && ownerOf(item);
  if (owner && isType(owner)) for (const name of parameters(owner.signature)) generic!.add(name);
  if (item && isType(item) && item.signature !== text)
    for (const name of parameters(item.signature)) generic!.add(name);
  let pos = 0;
  let named = false;
  let path = "";
  let previous = 0;

  // Keep every byte of the declaration, including literal defaults, separators
  // and whitespace. Match identifiers only in code, never inside strings.
  for (const token of text.matchAll(tokens)) {
    const value = token[0];
    const end = token.index + value.length;
    path = token.index === previous + 1 && text[previous] === "." ? path + "." + value : value;
    previous = end;
    let style: string | undefined;
    let target: Item | undefined;
    if (value.startsWith("#")) style = "comment";
    else if (item && (value === "->" || value === "::")) style = "operator";
    else if (/["']/.test(value)) style = "string";
    else if (item && !implementation && !named && value === item.name) {
      named = true;
      style = linkName ? "name" : "definition";
      if (linkName) target = item;
    } else if (keywords.has(value)) style = "keyword";
    else if (/^\d|^(true|false|None)$/.test(value)) style = "literal";
    else if (text[end] === "(" || text.slice(token.index - 3, token.index) === "fn ") style = "call";
    else if ((text[end] !== ":" || text.startsWith("::", end)) && text[end] !== ".") {
      if (item && !generic!.has(value)) {
        const candidate = resolve(path, item, false) ?? (path === "dict" ? resolve("Dict", item, false) : undefined);
        if (candidate && candidate !== item && isType(candidate)) target = candidate;
      }
      if (target || generic?.has(value) || /^[A-Z]|^(int|float|bool|str|dict|any)$/.test(value)) style = "type";
    }
    if (!style) continue;
    nodes.push(text.slice(pos, token.index));
    nodes.push(target
      ? <a class={style} aria-label={style === "name" ? displayPath(target) : undefined}
           href={"#" + itemHash(target)}>{value}</a>
      : <span class={style}>{value}</span>);
    pos = end;
  }
  nodes.push(text.slice(pos));
  return nodes;
}

export function Declaration(props: { item: Item; linked?: boolean; forms?: string[]; implementation?: string }) {
  const forms = () => props.implementation ? [props.implementation] : props.forms ?? signatures(props.item);
  return (
    <For each={forms()} fallback={<a class="name" href={"#" + itemHash(props.item)}>{props.item.name}</a>}>
      {(text, i) =>
        <code class="declaration">
          {highlight(text, props.item, !!props.linked && !i(), !!props.implementation)}
        </code>
      }
    </For>
  );
}

export function ChainForm(props: { item: Item; form: ChainSignature; linked?: boolean }) {
  return (
    <div class="chain-form">
      <code class="chain-receiver">{highlight(props.form.receiver, props.item)}</code>
      <code class="declaration">{highlight(props.form.signature, props.item, props.linked)}</code>
    </div>
  );
}

export function CopyButton(props: { text: string; label: string; element: () => HTMLElement }) {
  let timer: number | undefined;
  const [copied, setCopied] = createSignal(false);
  onCleanup(() => clearTimeout(timer));

  async function copy() {
    try {
      await navigator.clipboard.writeText(props.text);
    } catch {
      // Local files can lack clipboard access. Select only the source text,
      // never the controls or the rest of the documentation.
      const selection = window.getSelection();
      selection?.selectAllChildren(props.element());
      let done = false;
      try { done = !!selection && document.execCommand("copy"); } catch {}
      if (!done) {
        announce("Select the code and use your device’s copy command.");
        return;
      }
      selection?.removeAllRanges();
    }
    setCopied(true);
    announce("Copied " + props.label);
    clearTimeout(timer);
    timer = window.setTimeout(() => setCopied(false), 1600);
  }
  return (
    <button class="copy" title={"Copy " + props.label} aria-label={"Copy " + props.label} onClick={copy}>
      <Icon name={copied() ? "check" : "copy"} />
    </button>
  );
}

export function ReceiverHint(props: { item: Item }) {
  const {effects, qualifiedSignatures} = props.item;
  if (!qualifiedSignatures?.some(line => /\(\s*self\s*:/.test(line))) return null;
  const view = effects.includes("View");
  if (!view && !effects.includes("Mutates")) return null;
  return (
    <small class="receiver-note">
      Pass <span>&amp;value</span> as <span>self</span>
      {view ? " for a view of the original." : " to change the original."}
    </small>
  );
}

function qualifiedLabel(item: Item) {
  if (item.kind !== "variant") return "Qualified call";
  return isCallable(item) ? "Qualified constructor" : "Qualified value";
}

export function Signature(props: { item: Item; variant?: "qualified" | "constructor" }) {
  let forms!: HTMLDivElement;
  const {item, variant} = props;
  const lines = variant === "qualified" ? item.qualifiedSignatures!
    : variant === "constructor" ? [item.constructorSignature!] : signatures(item);
  return (
    <div class="signature" classList={{ qualified: variant === "qualified", "constructor-form": variant === "constructor" }}>
      {variant && <span class="form-label">{variant === "qualified" ? qualifiedLabel(item) : "Constructor"}</span>}
      <div ref={forms}><Declaration item={item} forms={lines}/></div>
      {variant === "qualified" && <ReceiverHint item={item}/>}
      <CopyButton text={lines.join("\n")} label={variant ? variant + " signature" : "signature"} element={() => forms}/>
    </div>
  );
}

export function Snippet(props: { text: string; label: "source" | "example"; language?: string }) {
  let code!: HTMLElement;
  const language = () => props.language || "u";
  const isU = () => /^(?:u|ulang)(?:\s*,|$)/i.test(language());
  return (
    <figure>
      <figcaption>
        {isU() ? language().replace(/^(?:ulang|u)/i, "U") : language()}
        <CopyButton text={props.text} label={props.label} element={() => code}/>
      </figcaption>
      <pre tabIndex={0}><code ref={code}>{isU() ? highlight(props.text) : props.text}</code></pre>
    </figure>
  );
}
