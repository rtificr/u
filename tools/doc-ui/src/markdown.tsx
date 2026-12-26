// Only recognized U references and local section names produce links. Source,
// Markdown, and unknown markup are always passed to Solid as text.
import { createMemo, createSignal, For, onCleanup, type JSX } from "solid-js";
import { Dynamic } from "solid-js/web";
import { announce, currentCatalog, itemHash, resolve, type Item } from "./model";

function Icon(props: { name: "link" | "copy" | "check" }) {
  return <svg aria-hidden="true"><use href={"#" + props.name + "-icon"} /></svg>;
}

export function sectionHref(slug: string, context?: Item): string {
  return "#" + (context ? itemHash(context) : currentCatalog().prefix) + "/" + encodeURIComponent(slug);
}

type HeadingTag = "h2" | "h3" | "h4" | "h5" | "h6";

export function Heading(props: {
  title: string; slug: string; tag?: HeadingTag; context?: Item; count?: number;
}) {
  return (
    <Dynamic component={props.tag ?? "h2"} data-title={props.title} data-slug={props.slug}>
      {props.title}
      {props.count !== undefined && <span class="amount">{props.count}</span>}
      <a class="permalink" href={sectionHref(props.slug, props.context)} aria-label={"Link to " + props.title}>
        <Icon name="link" />
      </a>
    </Dynamic>
  );
}

function inline(text: string, context?: Item): JSX.Element {
  const tokens = /\[([^\]\n]{1,300})\]\(((?:[^()\s]|\(\)){1,500})\)|`([^`\n]+)`|\*\*([^*\n]+)\*\*|\*([^*\n]+)\*/g;
  const nodes: JSX.Element[] = [];
  let pos = 0;
  for (const match of text.matchAll(tokens)) {
    const [full, label, target, literal, bold, italic] = match;
    nodes.push(text.slice(pos, match.index));
    if (target) {
      const node = /^`.*`$/.test(label) ? <code>{label.slice(1, -1)}</code> : label;
      const [path, slug] = target.split("#");
      const item = path ? resolve(path, context) : context;
      if (slug && (!path || item)) {
        nodes.push(<a href={sectionHref(slug, item)}>{node}</a>);
      } else if (item && path) {
        nodes.push(<a href={"#" + itemHash(item)}>{node}</a>);
      } else {
        nodes.push(full);
      }
    } else if (literal) {
      const item = resolve(literal, context);
      const code = <code>{literal}</code>;
      nodes.push(item && item !== context ? <a href={"#" + itemHash(item)}>{code}</a> : code);
    } else {
      nodes.push(bold ? <strong>{bold}</strong> : <em>{italic}</em>);
    }
    pos = match.index + full.length;
  }
  nodes.push(text.slice(pos));
  return nodes;
}

export function Inline(props: { text: string; context?: Item }) {
  return <>{inline(props.text, props.context)}</>;
}

const keywords = new Set(("as break class const continue else enum except extern finally fn for if impl " +
  "in interface let match mod module pub raise return try use while with yield from").split(" "));

function highlight(text: string, context?: Item): JSX.Element {
  const tokens = /#[^\n]*|[rf]{0,2}(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|\b\d[\d_]*(?:\.[\d_]+)?(?:e[+-]?[\d_]+)?|[a-z_]\w*/gi;
  const nodes: JSX.Element[] = [];
  let pos = 0;
  for (const token of text.matchAll(tokens)) {
    const value = token[0];
    const end = token.index + value.length;
    let style: string;
    if (value.startsWith("#")) style = "comment";
    else if (/["']/.test(value)) style = "string";
    else if (keywords.has(value)) style = "keyword";
    else if (/^\d|^(true|false|None)$/.test(value)) style = "literal";
    else if (text[end] === "(" || text.slice(token.index - 3, token.index) === "fn ") style = "call";
    else if (/^[A-Z]|^(int|float|bool|str|dict|any)$/.test(value)) style = "type";
    else continue;
    const type = context && style === "type" && resolve(value, context);
    nodes.push(text.slice(pos, token.index));
    nodes.push(type && type !== context && ["class", "enum", "interface", "type"].includes(type.kind)
      ? <a class="type" href={"#" + itemHash(type)}>{value}</a>
      : <span class={style}>{value}</span>);
    pos = end;
  }
  nodes.push(text.slice(pos));
  return nodes;
}

export function Snippet(props: {
  text: string; label: "signature" | "source" | "example"; language?: string; context?: Item;
}) {
  let code!: HTMLElement;
  let timer: number | undefined;
  const [copied, setCopied] = createSignal(false);
  onCleanup(() => clearTimeout(timer));

  async function copy() {
    try {
      await navigator.clipboard.writeText(props.text);
    } catch {
      // Some file:// browsers do not expose the async Clipboard API.
      const selection = window.getSelection();
      selection?.selectAllChildren(code);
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

  const language = () => props.language || "u";
  const isU = () => /^(?:u|ulang)(?:\s*,|$)/i.test(language());
  const action = (
    <button class="copy" title={"Copy " + props.label} aria-label={"Copy " + props.label} onClick={copy}>
      <Icon name={copied() ? "check" : "copy"} />
    </button>
  );
  const body = (
    <pre tabIndex={0}><code ref={code}>{isU() ? highlight(props.text, props.context) : props.text}</code></pre>
  );
  return props.label === "signature"
    ? <div class="signature">{body}{action}</div>
    : <figure><figcaption>{isU() ? language().replace(/^(?:ulang|u)/i, "U") : language()}{action}</figcaption>{body}</figure>;
}

type Block =
  | { kind: "paragraph"; text: string }
  | { kind: "list"; tag: "ul" | "ol"; entries: string[] }
  | { kind: "heading"; tag: HeadingTag; title: string; slug: string }
  | { kind: "code"; language: string; text: string };

function parse(text: string, reserved: string[]): Block[] {
  const lines = text.split(/\r?\n/);
  const blocks: Block[] = [];
  const slugs = new Set(reserved);
  const tags: HeadingTag[] = ["h2", "h2", "h3", "h4", "h5", "h6"];
  let previous: Block | undefined;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line) {
      previous = undefined;
      continue;
    }
    const fence = line.match(/^(`{3,}|~{3,})\s*(.*)/);
    const heading = line.match(/^(#{1,6})\s+(.+)/);
    const bullet = line.match(/^([-+*]|\d+\.)\s+(.+)/);
    if (fence) {
      const body = [];
      while (++i < lines.length) {
        const close = lines[i].trim();
        if (close.length >= fence[1].length && close === fence[1][0].repeat(close.length)) break;
        body.push(lines[i]);
      }
      previous = { kind: "code", language: fence[2], text: body.join("\n") };
    } else if (heading) {
      const title = heading[2].replace(/[`*]/g, "");
      const base = title.toLowerCase().replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-|-$/g, "") || "section";
      let slug = base;
      for (let n = 2; slugs.has(slug); n++) slug = base + "-" + n;
      slugs.add(slug);
      previous = { kind: "heading", tag: tags[heading[1].length - 1], title, slug };
    } else if (bullet) {
      const tag = /^\d/.test(bullet[1]) ? "ol" : "ul";
      if (previous?.kind === "list" && previous.tag === tag) {
        previous.entries.push(bullet[2]);
        continue;
      }
      previous = { kind: "list", tag, entries: [bullet[2]] };
    } else if (previous?.kind === "list") {
      previous.entries[previous.entries.length - 1] += " " + line;
      continue;
    } else if (previous?.kind === "paragraph") {
      previous.text += " " + line;
      continue;
    } else {
      previous = { kind: "paragraph", text: line };
    }
    blocks.push(previous);
  }
  return blocks;
}

export function Markdown(props: { text: string; reserved: string[]; context?: Item }) {
  const blocks = createMemo(() => parse(props.text, props.reserved));
  return (
    <For each={blocks()}>{block => {
      switch (block.kind) {
        case "code": return <Snippet text={block.text} language={block.language} label="example" />;
        case "paragraph": return <p><Inline text={block.text} context={props.context} /></p>;
        case "heading": return <Heading title={block.title} slug={block.slug} tag={block.tag} context={props.context} />;
        case "list": return (
          <Dynamic component={block.tag}>
            <For each={block.entries}>{text => <li><Inline text={text} context={props.context} /></li>}</For>
          </Dynamic>
        );
      }
    }}</For>
  );
}
