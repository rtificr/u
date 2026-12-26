import { For, createEffect, createSignal, onCleanup, onMount } from "solid-js";
import { currentCatalog, itemHash, library, primary } from "./model";

export function media(query: string) {
  const m = matchMedia(query);
  const [matches, set] = createSignal(m.matches);
  const update = () => set(m.matches);
  m.addEventListener("change", update);
  onCleanup(() => m.removeEventListener("change", update));
  return matches;
}

export function Theme() {
  const systemDark = media("(prefers-color-scheme: dark)");
  const [mode, setMode] = createSignal("system");
  try {
    const saved = localStorage.getItem("ulang-doc-theme");
    if (saved === "dark" || saved === "light") setMode(saved);
  } catch { /* Local files may have storage disabled. */ }

  createEffect(() => {
    document.documentElement.dataset.theme = mode() === "system"
      ? (systemDark() ? "dark" : "light") : mode();
  });

  return (
    <label class="theme" data-mode={mode()}>
      <svg viewBox="0 0 20 20" aria-hidden="true">
        <g class="system"><rect x="2" y="3" width="16" height="11" rx="1.5"/><path d="M7 17h6m-3-3v3"/></g>
        <g class="light"><circle cx="10" cy="10" r="4"/><path d="M10 1v2m0 14v2M1 10h2m14 0h2M4 4l1 1m10 10 1 1M4 16l1-1M15 5l1-1"/></g>
        <path class="dark" d="M17.5 12.3A8 8 0 0 1 7.7 2.5a8 8 0 1 0 9.8 9.8z"/>
      </svg>
      <select id="theme" value={mode()} aria-label="Color theme" title="Color theme"
        onChange={event => {
          setMode(event.currentTarget.value);
          try { localStorage.setItem("ulang-doc-theme", mode()); } catch { /* optional */ }
        }}>
        <option value="system">System</option>
        <option value="light">Light</option>
        <option value="dark">Dark</option>
      </select>
    </label>
  );
}

export function Sidebar(props: { id: string | undefined }) {
  const {groups, prefix} = currentCatalog();
  const other = prefix ? primary : library;
  let sidebar!: HTMLElement;
  createEffect(() => {
    const id = props.id;
    // Open the active group on navigation while leaving other toggles alone.
    queueMicrotask(() => {
      if (id === undefined || !sidebar.isConnected) return;
      const active = sidebar.querySelector<HTMLElement>("[aria-current]");
      if (!active) return;
      const section = active.closest("details");
      if (section) section.open = true;
      const top = active.offsetTop;
      if (top < sidebar.scrollTop || top + active.offsetHeight > sidebar.scrollTop + sidebar.clientHeight) {
        sidebar.scrollTop = top - sidebar.clientHeight / 3;
      }
    });
  });
  return (
    <nav id="sidebar" ref={sidebar} aria-label="API index">
      <a href={"#" + prefix} class="overview" aria-current={props.id === "" ? "page" : undefined}>
        <svg viewBox="0 0 20 20" aria-hidden="true"><path d="M10 5C8 3 5 3 2 3v13c3 0 6 0 8 2 2-2 5-2 8-2V3c-3 0-6 0-8 2Zm0 0v13"/></svg>
        Overview
      </a>
      {other && <a class="overview switch" href={"#" + other.prefix} title={other.reference.name}>
        {prefix ? "Back to project" : "Standard library"}
      </a>}
      <For each={[...groups]}>{([group, members]) =>
        <details>
          <summary>{group}<span class="amount">{members.length}</span></summary>
          <For each={members}>{item =>
            <a href={"#" + itemHash(item)} title={item.signature || item.id}
              aria-current={item.id === props.id ? "page" : undefined}>{item.name}</a>
          }</For>
        </details>
      }</For>
    </nav>
  );
}

export interface Section {
  node: HTMLElement;
  slug: string;
  title: string;
}

interface OutlineProps { sections: Section[]; id: string }

export function Contents(props: OutlineProps) {
  const { prefix } = currentCatalog();
  const [active, setActive] = createSignal("");
  const update = () => {
    const edge = document.querySelector("header")!.offsetHeight + 48;
    const atBottom = window.scrollY > 0 &&
      document.documentElement.scrollHeight - innerHeight - window.scrollY < 2;
    let slug = "";
    for (const section of props.sections) {
      if (!atBottom && section.node.getBoundingClientRect().top > edge) break;
      slug = section.slug;
    }
    setActive(slug);
  };
  createEffect(update);
  onMount(() => {
    window.addEventListener("scroll", update, {passive: true});
    onCleanup(() => window.removeEventListener("scroll", update));
  });
  return (
    <nav id="contents" aria-label="On this page" hidden={!props.sections.length}>
      <div class="eyebrow">On this page</div>
      <For each={props.sections}>{section =>
        <a classList={{sub: section.node.tagName !== "H2"}}
          href={"#" + prefix + encodeURIComponent(props.id) + "/" + encodeURIComponent(section.slug)}
          aria-current={section.slug === active() ? "location" : undefined}>{section.title}</a>
      }</For>
    </nav>
  );
}

export function Outline(props: OutlineProps) {
  return (
    <details id="outline" hidden={!props.sections.length}>
      <summary>On this page</summary>
      <Contents id={props.id} sections={props.sections} />
    </details>
  );
}
