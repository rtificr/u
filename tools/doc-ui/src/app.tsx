import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { render } from "solid-js/web";
import { Content, Entries } from "./content";
import { announce, currentCatalog, type Catalog } from "./model";
import { Contents, Outline, Sidebar, Theme, media, type Section } from "./navigation";
import { buildIndex, emptyQuery, type Query } from "./search";

function decode(value: string): string {
  try { return decodeURIComponent(value); } catch { return value; }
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
      const first = results.querySelector<HTMLAnchorElement>("#matches .name");
      if (event.key === "Enter" || event.key === "ArrowDown") {
        event.preventDefault();
        if (!search()) update({});
        else if (event.key === "Enter") first?.click();
        else first?.focus();
      }
    } else if (!(target instanceof HTMLSelectElement) && (event.key === "/" || event.key === "s")) {
      event.preventDefault();
      input.focus();
      input.select();
    } else if (results.contains(target) && target.matches(".name") && ["ArrowUp", "ArrowDown"].includes(event.key)) {
      event.preventDefault();
      const row = target.closest("li");
      const next = event.key === "ArrowUp" ? row?.previousElementSibling : row?.nextElementSibling;
      (next?.querySelector<HTMLElement>(".name") || input).focus();
    }
  }

  // Retain the document when jumping between its sections. The HTML
  // fragment is the only routing state a shared link needs.
  function navigate() {
    const catalog = currentCatalog();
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
    document.title = (dest.id ? dest.id + " · " : "") + reference.name + " · U API reference";
    const headings = [...article.querySelectorAll<HTMLElement>("[data-slug]")].map(node => ({
      node, slug: node.dataset.slug!, title: node.dataset.title || node.innerText,
    }));
    setSections(headings);
    const target = headings.find(entry => entry.slug === dest.slug)?.node;
    if (target) {
      if (target.nextElementSibling instanceof HTMLDetailsElement) target.nextElementSibling.open = true;
      target.scrollIntoView();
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
              placeholder={mobile() ? "Search" : "Search names, types, or behavior"}
              aria-label="Search documentation" aria-keyshortcuts="/ s" autocomplete="off" spellcheck={false}
              onInput={event => update({ q: event.currentTarget.value })}/>
            <kbd>/</kbd>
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
            </div>
            <Entries id="matches" qualified members={matches()}/>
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
  const [catalog, setCatalog] = createSignal(currentCatalog());
  return <Show when={catalog()} keyed>{site => <Reader catalog={site} switchTo={setCatalog}/>}</Show>;
}

render(App, document.getElementById("documentation")!);
