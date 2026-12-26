import { createMemo, createSignal, For, Show } from "solid-js";
import {
  catalogOf, chainText, currentCatalog, displayPath, groupHash, isType, itemHash, memberSlug, ownerOf, resolve,
  listedSignatures, signatures, type Item,
} from "./model";
import { ChainForm, CopyButton, Declaration, Icon, ReceiverHint, Signature, Snippet } from "./code";
import { Heading, Inline, Markdown, sectionHref } from "./markdown";
import { matchingChains } from "./search";

export function Entries(props: { members: Item[]; qualified?: boolean; query?: string; id?: string }) {
  const explicit = () => props.query?.includes("::");
  return (
    <ul class="entries" id={props.id}>
      <For each={props.members} fallback={<li class="empty">No matches. Try fewer words or clear the filters.</li>}>
        {item => {
          const owner = ownerOf(item);
          const forms = () => listedSignatures(item, explicit());
          const chains = createMemo(() => matchingChains(item, props.query ?? ""));
          let container!: HTMLDivElement;
          return (
            <li>
              <div class="entry-heading">
                <div class="forms" ref={container}>
                  <For each={chains()} fallback={<Declaration item={item} linked forms={forms()}/>}>
                    {(form, i) => <ChainForm item={item} form={form} linked={!i()}/>}
                  </For>
                </div>
                {props.qualified && !(explicit() && item.qualifiedSignatures) && <span class="scope">
                  {owner ? <a href={"#" + itemHash(owner)}>{owner.id}</a> : item.group}
                </span>}
                {props.id === "matches" && item.signature &&
                  <CopyButton text={chains().length ? chains().map(chainText).join("\n\n") : forms().join("\n")}
                    label={"signature for " + displayPath(item)} element={() => container}/>}
              </div>
              {explicit() && <ReceiverHint item={item}/>}
              {item.summary && <div class="description"><Inline text={item.summary} context={item}/></div>}
            </li>
          );
        }}
      </For>
    </ul>
  );
}

// Source order can interleave modules, primitive methods and interfaces.
// Follow the declaration index instead so every section and its outline entry
// sit under the type or module that owns the members.
function overviewGroups() {
  const { groups, api } = currentCatalog();
  const visited = new Set<string>();
  const ordered: { group: string; members: Item[]; depth: number }[] = [];
  function visit(group: string, depth: number) {
    const members = groups.get(group);
    if (!members || visited.has(group)) return;
    visited.add(group);
    ordered.push({group, members, depth});
    for (const item of members) visit(item.id, depth + 1);
  }
  for (const group of groups.keys()) if (!api.has(group)) visit(group, 0);
  for (const group of groups.keys()) visit(group, 0);
  return ordered;
}

function Overview() {
  const { reference, api } = currentCatalog();
  const groupsInOrder = overviewGroups();
  const tags = ["h2", "h3", "h4", "h5", "h6"] as const;
  const reserved = groupsInOrder.map(({group}) => "group-" + group);
  return (
    <>
      <div class="title">
        <h1>{reference.name}</h1>
        {reference.version && <span class="version">{reference.version}</span>}
      </div>
      <Markdown text={reference.docs} reserved={reserved}/>
      <For each={groupsInOrder} fallback={<p>No public items to display.</p>}>
        {({group, members, depth}) => (
          <>
            <Heading title={group} link={api.get(group)} slug={"group-" + group}
              tag={tags[Math.min(depth, tags.length - 1)]} count={members.length}/>
            <Entries members={members}/>
          </>
        )}
      </For>
    </>
  );
}

function Metadata(props: { item: Item; kind?: boolean }) {
  const item = props.item;
  const canonical = item.alias && resolve(item.alias, item, false);
  const effects = item.effects.filter(effect => !(effect === "Alias" && item.alias));
  return (
    <>
      {props.kind && <span class="kind">{item.kind}</span>}
      {item.inferred && <span class="kind" title="Type supplied by the checker">Inferred type</span>}
      <For each={effects}>{effect => <span class="badge" data-effect={effect}>{effect}</span>}</For>
      {item.alias && (
        <span class="alias">
          Alias of <code>{canonical && canonical !== item
            ? <a href={"#" + itemHash(canonical)}>{displayPath(canonical)}</a> : item.alias}</code>
        </span>
      )}
    </>
  );
}

function related(item: Item) {
  return item.related.map(id => resolve(id, item, false)).filter((entry): entry is Item => !!entry && entry !== item);
}

// Dot syntax is an alternate way to invoke a prelude function. It does not
// add a method to the type or change lookup of an existing member.
function chainedFunctions(item: Item) {
  if (!item.chainedFunctions?.length) return [];
  const {api, children} = catalogOf(item);
  const members = new Set(children.get(item.id)?.map(member => member.name));
  return item.chainedFunctions.map(id => api.get(id)).filter((fn): fn is Item =>
    !!fn?.chainSignatures?.length && !members.has(fn.name));
}

function reserved(item: Item) {
  const sections = [];
  if (catalogOf(item).children.has(item.id)) sections.push("members");
  if (item.implementations?.length) sections.push("implementations");
  if (chainedFunctions(item).length) sections.push("chained-calls");
  if (related(item).length) sections.push("see-also");
  if (item.source.code) sections.push("source");
  return sections;
}

function qualified(item: Item) {
  return item.qualifiedSignatures?.some(line => !signatures(item).includes(line));
}

function SourceLink(props: { item: Item; inline?: boolean }) {
  const { path, line, code } = props.item.source;
  const location = path + (line ? ":" + line : "");
  return code ? (
    <a class="source-link" href={sectionHref("source", props.item)} title={location}
      aria-label={props.inline ? "Source for " + displayPath(props.item) : "Source"}>
      <Icon name="source"/>{!props.inline && "Source"}
    </a>
  ) : (!props.inline && <span class="source-link">{location}</span>);
}

// Each member has its own declaration page. On a type page the same source
// text renders in place with section hashes scoped to the member.
function Member(props: { item: Item; owner: Item; onToggle: () => void }) {
  const { item, owner } = props;
  const slug = memberSlug(item);
  const others = related(item);
  const summary = item.summary && <Inline text={item.summary} context={item}/>;
  let heading!: HTMLHeadingElement;
  return (
    <section class="member">
      <div class="member-heading">
        <h3 ref={heading} data-slug={slug} data-title={item.name}>
          <Declaration item={item} linked/>
        </h3>
        <div class="member-actions">
          <a class="permalink" href={sectionHref(slug, owner)} aria-label={"Link to " + item.name}>
            <Icon name="link"/>
          </a>
          <SourceLink item={item} inline/>
          <CopyButton text={signatures(item).join("\n")} label={item.name + " signature"} element={() => heading}/>
        </div>
      </div>
      <div class="member-meta"><Metadata item={item}/></div>
      {item.docs || item.constructorSignature || qualified(item) || others.length ? (
        <details class="member-docs" open onToggle={props.onToggle}>
          <summary>{summary || "Details"}</summary>
          {item.constructorSignature && <Signature item={item} variant="constructor"/>}
          {qualified(item) && <Signature item={item} variant="qualified"/>}
          <Markdown text={item.docs} reserved={reserved(item)} context={item} embeddedIn={owner}/>
          {others.length > 0 && <div class="related">
            <span>See also</span>
            <For each={others}>{other =>
              <a href={"#" + itemHash(other)}>{displayPath(other)}</a>
            }</For>
          </div>}
        </details>
      ) : (summary && <p>{summary}</p>)}
    </section>
  );
}

function Members(props: { owner: Item; members: Item[] }) {
  const {owner, members} = props;
  const groups = new Map<string, Item[]>();
  for (const member of members) {
    if (!groups.has(member.kind)) groups.set(member.kind, []);
    groups.get(member.kind)!.push(member);
  }
  const labels = new Map([["method", "Methods"], ["field", "Fields"], ["variant", "Variants"],
    ["function", "Functions"], ["constant", "Constants"], ["type", "Types"]]);
  const title = (groups.size === 1 && labels.get(members[0].kind)) || "Members";
  const [collapsed, setCollapsed] = createSignal(false);
  let list!: HTMLDivElement;

  function toggle() {
    const expand = collapsed();
    for (const row of list.querySelectorAll<HTMLDetailsElement>("details.member-docs")) row.open = expand;
    setCollapsed(!expand);
  }
  return (
    <>
      <div class="member-index">
        <Heading title={title} slug="members" context={owner} count={members.length}/>
        {isType(owner) && members.some(item => item.docs || item.constructorSignature || qualified(item) || item.related.length) &&
          <button class="fold" onClick={toggle}>{collapsed() ? "Expand all" : "Collapse all"}</button>}
      </div>
      {isType(owner) ? (
        <div class="members" ref={list}>
          <For each={[...groups]}>{([kind, items]) => (
            <>
              {groups.size > 1 && <h3 class="group-label">{labels.get(kind) || kind}</h3>}
              <For each={items}>{item =>
                <Member item={item} owner={owner} onToggle={() => setCollapsed(!list.querySelector("details[open]"))}/>
              }</For>
            </>
          )}</For>
        </div>
      ) : <Entries members={members}/>}
    </>
  );
}

function Implementations(props: { item: Item }) {
  const item = props.item;
  const catalog = catalogOf(item);
  return (
    <>
      <Heading title="Implementations" slug="implementations" context={item}/>
      <For each={item.implementations}>{implementation => (
        <section class="implementation">
          <Declaration item={item} implementation={implementation.signature}/>
          <div class="related">
            <For each={implementation.methods}>{id => {
              const method = catalog.api.get(id);
              if (!method) return <code>{id}</code>;
              const local = ownerOf(method) === item;
              return <a href={local ? sectionHref(memberSlug(method), item) : "#" + itemHash(method)}>
                {local ? method.name : displayPath(method)}
              </a>;
            }}</For>
          </div>
        </section>
      )}</For>
    </>
  );
}

function ChainList(props: { functions: Item[]; linked?: boolean }) {
  return (
    <ul class="entries chains">
      <For each={props.functions}>{item => (
        <li>
          <For each={item.chainSignatures}>{(form, index) => {
            let container!: HTMLDivElement;
            const number = item.chainSignatures!.length > 1 ? " " + (index() + 1) : "";
            return (
              <div class="chain-row">
                <div ref={container}><ChainForm item={item} form={form} linked={props.linked}/></div>
                <CopyButton text={chainText(form)} label={item.name + " chained signature" + number}
                  element={() => container}/>
              </div>
            );
          }}</For>
        </li>
      )}</For>
    </ul>
  );
}

function ItemPage(props: { item: Item }) {
  const { reference, prefix, children } = currentCatalog();
  const item = props.item;
  const owner = ownerOf(item);
  const members = children.get(item.id);
  const chained = chainedFunctions(item);
  const others = related(item);
  const source = item.source;
  const path = source.path + (source.line ? ":" + source.line : "");
  const title = displayPath(item);

  return (
    <>
      <div class="trail">
        <a href={"#" + prefix}>{reference.name}</a> / <a href={"#" + groupHash(item.group)}>{item.group}</a>
        <SourceLink item={item}/>
      </div>
      <div class="title">
        <h1 class="item">
          {owner
            ? <><a class="owner" href={"#" + itemHash(owner)}>{owner.id}</a>{title.slice(owner.id.length)}</>
            : title}
        </h1>
        <Metadata item={item} kind/>
      </div>
      {item.signature && <Signature item={item}/>}
      {item.constructorSignature && <Signature item={item} variant="constructor"/>}
      {qualified(item) && <Signature item={item} variant="qualified"/>}
      {!!item.chainSignatures?.length && (
        <details class="chain-disclosure" open>
          <summary>
            {item.chainSignatures.length === 1 ? "Chained call" : "Chained calls"}
            {item.chainSignatures.length > 1 && <span class="amount">{item.chainSignatures.length}</span>}
          </summary>
          <ChainList functions={[item]}/>
        </details>
      )}
      {item.summary && <p class="summary"><Inline text={item.summary} context={item}/></p>}
      <Markdown text={item.docs} context={item} reserved={reserved(item)}/>
      {!!item.implementations?.length && <Implementations item={item}/>}
      {members && <Members owner={item} members={members}/>}
      {chained.length > 0 && (
        <>
          <Heading title="Chained calls" slug="chained-calls" context={item} count={chained.length}/>
          <p>Use dot syntax to call these prelude functions on the listed receiver types.</p>
          <ChainList functions={chained} linked/>
        </>
      )}
      {others.length > 0 && (
        <>
          <Heading title="See also" slug="see-also" context={item}/>
          <Entries members={others} qualified/>
        </>
      )}
      {source.code && (
        <>
          <Heading title="Source" slug="source" context={item}/>
          <details class="source">
            <summary>{path}</summary>
            {item.intrinsic && <p class="source-note">Intrinsic declaration. The signatures above show the accepted call forms.</p>}
            <Snippet text={source.code} label="source"/>
          </details>
        </>
      )}
    </>
  );
}

export function Content(props: { id: string }) {
  const { api, prefix } = currentCatalog();
  return (
    <Show when={props.id} fallback={<Overview/>}>
      <Show when={api.get(props.id)} keyed fallback={<><h1>Item not found</h1><a href={"#" + prefix}>Return to the overview</a></>}>
        {item => <ItemPage item={item}/>}
      </Show>
    </Show>
  );
}
