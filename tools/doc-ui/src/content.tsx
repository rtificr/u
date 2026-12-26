import { For, Show } from "solid-js";
import { currentCatalog, groupHash, itemHash, ownerOf, resolve, type Item } from "./model";
import { Heading, Inline, Markdown, sectionHref, Snippet } from "./markdown";

export function Entries(props: { members: Item[]; qualified?: boolean; id?: string }) {
  return (
    <ul class="entries" id={props.id}>
      <For each={props.members} fallback={<li class="empty">No matches. Try fewer words or clear your filters.</li>}>
        {item => (
          <li>
            <div class="entry-name">
              <a class="name" href={"#" + itemHash(item)}>{props.qualified ? item.id : item.name}</a>
              <span class="kind">{item.kind}</span>
            </div>
            <div class="description">
              {item.summary
                ? <Inline text={item.summary} context={item} />
                : item.signature && <code>{item.signature}</code>}
            </div>
          </li>
        )}
      </For>
    </ul>
  );
}

function Overview() {
  const { groups, reference } = currentCatalog();
  const groupsInOrder = Array.from(groups);
  const reserved = groupsInOrder.map(([group]) => "group-" + group);
  return (
    <>
      <div class="trail">Overview</div>
      <div class="title">
        <h1>{reference.name}</h1>
        {reference.version && <span class="version">{reference.version}</span>}
      </div>
      <Markdown text={reference.docs} reserved={reserved} />
      <For each={groupsInOrder} fallback={<p>No public items to display.</p>}>
        {([group, members]) => (
          <>
            <Heading title={group} slug={"group-" + group} count={members.length} />
            <Entries members={members} />
          </>
        )}
      </For>
    </>
  );
}

// Content keys this component by declaration. Its immutable relationships are
// resolved once, including direct children separately from curated references.
function ItemPage(props: { item: Item }) {
  const { reference, prefix } = currentCatalog();
  const item = props.item;
  const owner = ownerOf(item);
  const canonical = item.alias && resolve(item.alias, item, false);
  const effects = item.effects.filter(effect => !(effect === "Alias" && item.alias));
  const members = ["module", "class", "enum", "interface", "type"].includes(item.kind)
    ? reference.items.filter(child => ownerOf(child) === item) : [];
  const related = item.related.map(id => resolve(id, item, false)).filter((entry): entry is Item => !!entry && entry !== item);
  const source = item.source;
  const path = source.path + (source.line ? ":" + source.line : "");
  const reserved = [];
  if (members.length) reserved.push("members");
  if (related.length) reserved.push("see-also");
  if (source.code) reserved.push("source");

  return (
    <>
      <div class="trail">
        <a href={"#" + prefix}>{reference.name}</a> / <a href={"#" + groupHash(item.group)}>{item.group}</a>
        {source.code ? (
          <a class="source-link" href={sectionHref("source", item)} title={path}>
            <svg aria-hidden="true"><use href="#source-icon" /></svg>Source
          </a>
        ) : <span class="source-link">{path}</span>}
      </div>
      <div class="title">
        <h1 class="item">
          {owner
            ? <><a class="owner" href={"#" + itemHash(owner)}>{owner.id}</a>{item.id.slice(owner.id.length)}</>
            : item.id}
        </h1>
        <span class="kind">{item.kind}</span>
        <For each={effects}>{effect => <span class="badge" data-effect={effect}>{effect}</span>}</For>
        {item.alias && (
          <span class="alias">
            Alias of <code>{canonical && canonical !== item
              ? <a href={"#" + itemHash(canonical)}>{canonical.id}</a> : item.alias}</code>
          </span>
        )}
      </div>
      {item.signature && <Snippet text={item.signature} label="signature" context={item} />}
      {item.summary && <p class="summary"><Inline text={item.summary} context={item} /></p>}
      <Markdown text={item.docs} context={item} reserved={reserved} />
      {members.length > 0 && (
        <>
          <Heading title="Members" slug="members" context={item} />
          <Entries members={members} />
        </>
      )}
      {related.length > 0 && (
        <>
          <Heading title="See also" slug="see-also" context={item} />
          <Entries members={related} qualified />
        </>
      )}
      {source.code && (
        <>
          <Heading title="Source" slug="source" context={item} />
          <details class="source">
            <summary>{path}</summary>
            <Snippet text={source.code} label="source" />
          </details>
        </>
      )}
    </>
  );
}

export function Content(props: { id: string }) {
  const { api, prefix } = currentCatalog();
  return (
    <Show when={props.id} fallback={<Overview />}>
      <Show when={api.get(props.id)} keyed fallback={<><h1>Item not found</h1><a href={"#" + prefix}>Return to the overview</a></>}>
        {item => <ItemPage item={item} />}
      </Show>
    </Show>
  );
}
