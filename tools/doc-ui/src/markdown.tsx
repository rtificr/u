// Only recognized U references and local section names produce links. Source,
// Markdown, and unknown markup are always passed to Solid as text.
import { createMemo, For, type JSX } from "solid-js";
import { Dynamic } from "solid-js/web";
import { currentCatalog, itemHash, memberSlug, resolve, type Item } from "./model";
import { Icon, Snippet } from "./code";

export function sectionHref(slug: string, context?: Item): string {
  return "#" + (context ? itemHash(context) : currentCatalog().prefix) + "/" + encodeURIComponent(slug);
}

type HeadingTag = "h2" | "h3" | "h4" | "h5" | "h6";

export function Heading(props: {
  title: string; slug: string; tag?: HeadingTag; context?: Item; count?: number; embedded?: boolean; link?: Item;
}) {
  return (
    <Dynamic component={props.tag ?? "h2"} data-title={props.title} data-slug={props.slug} data-embedded={props.embedded || undefined}>
      {props.link ? <a class="group-title" href={"#" + itemHash(props.link)}>{props.title}</a> : props.title}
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

export function Markdown(props: { text: string; reserved: string[]; context?: Item; embeddedIn?: Item }) {
  const blocks = createMemo(() => parse(props.text, props.reserved));
  return (
    <For each={blocks()}>{block => {
      switch (block.kind) {
        case "code": return <Snippet text={block.text} language={block.language} label="example" />;
        case "paragraph": return <p><Inline text={block.text} context={props.context} /></p>;
        case "heading": {
          if (props.embeddedIn && props.context) {
            const nested: Record<HeadingTag, HeadingTag> = { h2: "h4", h3: "h5", h4: "h6", h5: "h6", h6: "h6" };
            return <Heading title={block.title} slug={memberSlug(props.context) + "." + block.slug}
              tag={nested[block.tag]} context={props.embeddedIn} embedded/>;
          }
          return <Heading title={block.title} slug={block.slug} tag={block.tag} context={props.context}/>;
        }
        case "list": return (
          <Dynamic component={block.tag}>
            <For each={block.entries}>{text => <li><Inline text={text} context={props.context} /></li>}</For>
          </Dynamic>
        );
      }
    }}</For>
  );
}
