import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { render } from "solid-js/web";
import { Content, Entries } from "./content";
import { announce, catalogOf, currentCatalog, displayPath, itemHash, resolve, type Catalog } from "./model";
import { Contents, Outline, Sidebar, Theme, media, type Section } from "./navigation";
import { buildIndex, emptyQuery, type Query } from "./search";

function decode(value: string): string {
  try { return decodeURIComponent(value); } catch { return value; }
}

// Canonicalize before choosing a reader. A project can link directly to a
// built-in conversion, which lives in the independent standard library index.
function routedCatalog() {
  const catalog = currentCatalog();
  const hash = location.hash.slice(1 + catalog.prefix.length);
  if (hash.startsWith("?")) return catalog;
  const [id, slug = ""] = hash.split("/").map(decode);
  const item = id && resolve(id);
  if (item && (id !== item.id || catalogOf(item) !== catalog)) {
    history.replaceState(history.state, "", "#" + itemHash(item) + (slug ? "/" + encodeURIComponent(slug) : ""));
  }
  return currentCatalog();
}

function Reader(props: { catalog: Catalog; switchTo: (catalog: Catalog) => void }) {
  const {prefix, reference} = props.catalog;
  const { filters, fromHash, toHash, ranked } = buildIndex(props.catalog);
  function route() {
    const hash = location.hash.slice(1 + prefix.length);
    if (hash.startsWith("?")) return { id: "", slug: "", search: fromHash(hash.slice(1)) };
    const [id, slug = ""] = hash.split("/").map(decode);
    return { id, slug, search: undefined };
  }
  const [page, setPage] = createSignal(route());
  const [sections, setSections] = createSignal<Section[]>([]);
  const compact = media("(max-width: 1060px)");
  const mobile = media("(max-width: 760px)");
  const search = createMemo(() => page().search);
  const current = createMemo(() => search() ? undefined : page().id);
  const matches = createMemo(() => {
    const query = search();
    return query ? ranked(query) : [];
  });
  const count = () => matches().length + (matches().length === 1 ? " item" : " items");
  let input!: HTMLInputElement;
  let drawer!: HTMLDialogElement;
  let main!: HTMLElement;
  let article!: HTMLElement;
  let results!: HTMLElement;

  function update(patch: Partial<Query>) {
    const query = { ...(search() || emptyQuery), ...patch };
    const hash = toHash(query);
    if (search()) history.replaceState(history.state, "", hash);
    else history.pushState({ search: true }, "", hash);
    setPage(route());
  }

  function focusResult(link: HTMLElement | null | undefined) {
    if (link) {
      link.focus({preventScroll: true});
      link.closest("li")?.scrollIntoView({block: "nearest"});
    } else input.focus({preventScroll: true});
  }

  function keyboard(event: KeyboardEvent) {
    if (event.ctrlKey || event.altKey || event.metaKey || event.isComposing || drawer.open) return;
    const target = event.target;
    if (!(target instanceof HTMLElement)) return;
    if (event.key === "Escape") {
      event.preventDefault();
      if (!search()) input.blur();
      else if (history.state?.search) history.back();
      else location.hash = prefix;
    } else if (target === input) {
      if (event.key === "Enter") {
        event.preventDefault();
        if (!search()) update({});
        else results.querySelector<HTMLAnchorElement>("#matches .name")?.click();
      } else if (!event.shiftKey && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
        event.preventDefault();
        if (!search()) update({});
        const selector = event.key === "ArrowUp" ? "li:last-child" : "li:first-child";
        focusResult(results.querySelector<HTMLElement>("#matches " + selector + " .name"));
      }
    } else if (!(target instanceof HTMLSelectElement) && (event.key === "/" || event.key.toLowerCase() === "s")) {
      event.preventDefault();
      input.focus();
      input.select();
    } else if (results.contains(target) && target.matches(".name") && ["ArrowUp", "ArrowDown"].includes(event.key)) {
      event.preventDefault();
      const row = target.closest("li");
      const next = event.key === "ArrowUp" ? row?.previousElementSibling : row?.nextElementSibling;
      focusResult(next?.querySelector<HTMLElement>(".name"));
    }
  }

  // Retain the document when jumping between its sections. The HTML
  // fragment is the only routing state a shared link needs.
  function navigate() {
    const catalog = routedCatalog();
    if (catalog !== props.catalog) {
      props.switchTo(catalog);
      return;
    }
    const dest = route();
    setPage(dest);
    drawer.close();
    document.querySelector<HTMLDetailsElement>("#outline")?.removeAttribute("open");
    if (dest.search) input.focus();
  }

  onMount(() => {
    const click = (event: MouseEvent) => {
      if (event.button || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
      if (event.defaultPrevented || !(event.target instanceof Element)) return;
      if (event.target.closest("a")?.href === location.href) {
        event.preventDefault();
        navigate();
      }
    };
    window.addEventListener("hashchange", navigate);
    document.addEventListener("click", click);
    document.addEventListener("keydown", keyboard);
    onCleanup(() => {
      window.removeEventListener("hashchange", navigate);
      document.removeEventListener("click", click);
      document.removeEventListener("keydown", keyboard);
    });
  });
  createEffect(() => { if (!mobile()) drawer.close(); });
  createEffect(() => {
    const dest = page();
    if (dest.search) {
      document.title = "Search · " + reference.name;
      setSections([]);
      announce(count());
      window.scrollTo(0, 0);
      return;
    }
    const pageItem = props.catalog.api.get(dest.id);
    const title = pageItem ? displayPath(pageItem) : dest.id;
    document.title = (title ? title + " · " : "") + reference.name + " · U API reference";
    const headings = [...article.querySelectorAll<HTMLElement>("[data-slug]")].map(node => ({
      node, slug: node.dataset.slug!, title: node.dataset.title || node.innerText,
    }));
    // Inline examples have permanent links, but listing every "Examples"
    // heading would obscure the list of member names.
    setSections(headings.filter(entry => !entry.node.hasAttribute("data-embedded")));
    const target = headings.find(entry => entry.slug === dest.slug)?.node;
    if (target) {
      const details = target.closest(".member")?.querySelector<HTMLDetailsElement>(".member-docs");
      if (details) details.open = true;
      if (target.nextElementSibling instanceof HTMLDetailsElement) target.nextElementSibling.open = true;
      (target.closest<HTMLElement>(".member-heading") ?? target).scrollIntoView({block: "start"});
    } else window.scrollTo(0, 0);
    if (dest.id || dest.slug || document.activeElement !== document.body) {
      const destination = target || main;
      destination.tabIndex = -1;
      destination.focus({ preventScroll: true });
    }
  });

  return (
    <>
      <a href="#main" id="skip" onClick={event => {
        event.preventDefault();
        main.focus();
      }}>Skip to content</a>
      <header>
        <div class="frame">
          <button id="menu" aria-label="Open navigation" aria-haspopup="dialog" aria-controls="drawer"
            onClick={() => {
              drawer.showModal();
              drawer.querySelector("#sidebar [aria-current]")?.scrollIntoView({ block: "nearest" });
            }}>
            <svg viewBox="0 0 20 20" aria-hidden="true"><path d="M2 5h16M2 10h16M2 15h16"/></svg>
          </button>
          <a class="home-link" href={"#" + prefix}>API reference</a>
          <div role="search">
            <svg viewBox="0 0 20 20" aria-hidden="true"><circle cx="8.5" cy="8.5" r="6"/><path d="m13 13 5 5"/></svg>
            <input id="search" ref={input} type="search" value={search()?.q || ""}
              placeholder={mobile() ? "Search" : "Search names, signatures, and documentation"}
              aria-label="Search documentation" aria-keyshortcuts="/ s" aria-describedby="search-help"
              autocomplete="off" spellcheck={false}
              onInput={event => update({ q: event.currentTarget.value })}/>
            <kbd>/</kbd>
            <span id="search-help" class="sr-only">
              Use the up and down arrows to navigate results, Enter to open a declaration, and Escape to return.
            </span>
            <button id="filters" aria-label="Filter items" title="Filter items" onClick={() => {
              if (!search()) update({});
              (results.querySelector<HTMLSelectElement>("select:not([hidden])") || input).focus();
            }}>
              <svg viewBox="0 0 20 20" aria-hidden="true"><path d="M2 6h9m4 0h3M2 14h3m4 0h9"/><circle cx="13" cy="6" r="2"/><circle cx="7" cy="14" r="2"/></svg>
            </button>
          </div>
          <Theme />
        </div>
      </header>
      <div class="frame layout">
        <Show when={!mobile()}><Sidebar id={current()} /></Show>
        <main ref={main} id="main" tabIndex={-1}>
          <Show when={compact() && !mobile()}><Outline sections={sections()} id={page().id}/></Show>
          <section ref={results} id="results" hidden={!search()}>
            <div class="title"><h1>Search results</h1><span id="count">{count()}</span></div>
            <div class="filters">
              <For each={filters}>{({ key, values }) =>
                <select id={key} value={search()?.[key] || ""} aria-label={"Filter by " + key}
                  hidden={!values.length || (values.length === 1 && key !== "effect")}
                  onChange={event => update({ [key]: event.currentTarget.value })}>
                  <option value="">All {key}s</option>
                  <For each={values}>{value => <option value={value}>{value}</option>}</For>
                </select>
              }</For>
              <button id="reset" onClick={() => { update(emptyQuery); input.focus(); }}>Clear</button>
              <span class="search-shortcuts" aria-hidden="true">
                <kbd>↑</kbd><kbd>↓</kbd> Move <kbd>Enter</kbd> Open <kbd>Esc</kbd> Close
              </span>
            </div>
            <Entries id="matches" qualified explicitReceiver={search()?.q.includes("::")} members={matches()}/>
          </section>
          <article id="article" ref={article} hidden={!!search()}>
            <For each={current() === undefined ? [] : [page().id]}>{id => <Content id={id}/>}</For>
          </article>
        </main>
        <Show when={!compact()}><Contents sections={sections()} id={page().id}/></Show>
      </div>
      <dialog id="drawer" ref={drawer} aria-label="Navigation" onClick={event => {
        if ((event.target instanceof Element && event.target.closest("a")) || event.clientX > drawer.getBoundingClientRect().right) drawer.close();
      }}>
        <button autofocus aria-label="Close navigation" onClick={() => drawer.close()}>
          <svg aria-hidden="true"><use href="#close-icon"/></svg>
        </button>
        <Show when={mobile()}>
          <Outline sections={sections()} id={page().id}/>
          <Sidebar id={current()}/>
        </Show>
      </dialog>
    </>
  );
}

function App() {
  // Keep the project and library searches, filters and fragment paths independent.
  const [catalog, setCatalog] = createSignal(routedCatalog());
  return <Show when={catalog()} keyed>{site => <Reader catalog={site} switchTo={setCatalog}/>}</Show>;
}

render(App, document.getElementById("documentation")!);
