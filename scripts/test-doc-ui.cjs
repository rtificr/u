// Optional browser check for an index.html generated with the core library.
// node scripts/test-doc-ui.cjs path/to/index.html [screenshot-directory] [project/index.html]
// Resolve Playwright via NODE_PATH if installed separately. Set CHROMIUM_PATH
// to use a system Chromium instead of the browser installed by Playwright.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const {chromium} = require("playwright");
const href = item => "#" + encodeURIComponent(item.id);
const forms = item => [item.signature, ...(item.overloads || [])];
const chainText = form => form.receiver + "\n" + form.signature;
const title = item => item.qualifiedSignatures?.length ? item.id.replace(/\.([^.]+)$/, "::$1") : item.id;
const links = rows => rows.evaluateAll(nodes => nodes.map(a => a.getAttribute("href")));

function replaceData(html, id, value) {
  const json = JSON.stringify(value).replaceAll("&", "\\u0026").replaceAll("<", "\\u003c").replaceAll(">", "\\u003e");
  const slot = new RegExp('(<script id="' + id + '"[^>]*>)[\\s\\S]*?(</script>)');
  assert.match(html, slot);
  return html.replace(slot, (_, start, end) => start + json + end);
}

async function offlinePage(browser, errors) {
  const page = await browser.newPage({
    viewport: {width: 1440, height: 940}, colorScheme: "light", offline: true,
  });
  page.setDefaultTimeout(5000);
  page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => {
    if (message.type() === "error") errors.push(message.text());
  });
  page.on("request", request => {
    if (/^https?:/.test(request.url())) errors.push(request.url());
  });
  page.on("dialog", async dialog => {
    errors.push(dialog.message());
    await dialog.dismiss();
  });
  // Mock the initial blank page and each fresh document after a reload. Never
  // request permissions or overwrite a developer's system clipboard.
  function mockClipboard() {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: {async writeText(text) { window.copied = text; }},
    });
  }
  await page.addInitScript(mockClipboard);
  await page.evaluate(mockClipboard);
  return page;
}

// Use a fresh document with the same generated UI. Escape the fixture exactly
// like the CLI so the assertions exercise rendering of the decoded strings.
async function checkUntrustedDocs(browser, html, method, errors) {
  const page = await offlinePage(browser, errors);
  const markup = '</script><script data-injected>window.docSentinel = 1</script>'
    + '<img data-injected src="https://example.invalid/pixel" onerror="window.docSentinel = 1">';
  const example = "# " + markup + "\n~~~more text\nassert(true)";
  const item = {
    id: "fixture.render", name: "render", group: "fixture", kind: "function",
    signature: "fn render() -> str", overloads: ["fn render(value: str = '" + markup + "') -> str"],
    chainSignatures: [{receiver: "data: " + markup, signature: "data.render(" + markup + ") -> str"}],
    qualifiedSignatures: ["fixture::render(" + markup + ") -> str"], summary: "A & B \u0001 " + markup,
    docs: [
      "## Source",
      "[Manual](https://example.invalid/reference) [Unsafe](javascript:void)",
      "[Data](data:text/html,demo) [Local](file:///never-read) [Known](" + method.id + ")",
      "~~~u", example, "~~~",
    ].join("\n"),
    effects: ['Reads" data-injected="yes'], related: [], alias: "javascript:void",
    source: {path: markup, line: 1, code: example},
  };
  const owner = {
    id: "fixture", name: "fixture", group: "Types", kind: "class", signature: "class fixture",
    constructorSignature: "fixture(value: str = '" + markup + "') -> fixture",
    summary: "", docs: "", effects: [], related: [], source: {path: "file.u", line: 1, code: ""},
    implementations: [{signature: "impl " + markup + " for fixture", methods: [item.id]}],
  };
  const fixture = {
    name: "Package <b data-injected>unsafe</b>", version: "1.0", items: [owner, item, method],
    docs: markup + "\n\n[Open fixture](fixture.render)",
  };
  await page.setContent(replaceData(html, "doc-data", fixture));
  async function assertInert() {
    assert.equal(await page.locator("[data-injected], #documentation :is(script,img,iframe,object,embed,[onerror])").count(), 0);
    assert.ok(await page.evaluate(() => window.docSentinel === undefined));
    assert.ok(await page.locator("a").evaluateAll(links => links.every(a => a.getAttribute("href").startsWith("#"))));
  }
  assert.equal(await page.locator("#article h1").textContent(), fixture.name);
  await assertInert();
  await page.getByRole("link", {name: "Open fixture"}).click();
  await page.locator("#article h1.item").waitFor();
  assert.equal(await page.locator("#article .summary").textContent(), item.summary);
  assert.equal(await page.locator("#article > figure code").textContent(), example);
  assert.deepEqual(await page.locator("#article p a").allTextContents(), ["Known"]);
  await page.locator(".source-link").click();
  await page.locator(".source[open]").waitFor();
  assert.equal(await page.locator(".source code").textContent(), item.source.code);
  await assertInert();
  assert.deepEqual(await page.locator("#article > .signature:not(.qualified) code").allTextContents(), forms(item));
  assert.equal(await page.locator(".chain-receiver").textContent(), item.chainSignatures[0].receiver);
  assert.equal(await page.locator(".chain-form .declaration").textContent(), item.chainSignatures[0].signature);
  await page.locator("h1 .owner").click();
  await page.locator(".member").waitFor();
  assert.equal(await page.locator("#article > .constructor-form code").textContent(), owner.constructorSignature);
  assert.equal(await page.locator(".implementation .declaration").textContent(), owner.implementations[0].signature);
  assert.equal(await page.locator(".member .qualified code").textContent(), item.qualifiedSignatures[0]);
  await assertInert();
  await page.getByRole("link", {name: "Known", exact: true}).click();
  await page.locator('#sidebar [aria-current][href="' + href(method) + '"]').waitFor();
  assert.equal(await page.locator("#article h1").textContent(), title(method));
  await page.close();
}

async function checkProjectLinks(browser, html, library, errors) {
  const page = await offlinePage(browser, errors);
  const local = {
    id: "scores.map", name: "map", group: "scores", kind: "function",
    signature: "pub fn map() -> str", summary: "One score.",
    docs: "[Local](map) [Convert](str()#examples) [An example](Array::push#examples)",
    effects: ["Computes"], related: ["prelude.map", "Array.push"],
    source: {path: "scores.u", line: 5, code: ""},
  };
  const base = {group: "scores", summary: "", docs: "", effects: [], related: [], source: local.source};
  const container = {
    ...base, id: "scores.Window", name: "Window", signature: "pub class Window<T>", kind: "class",
    constructorSignature: "Window(items: [T], *, limit: int = 16) -> Window<T>",
    implementations: [{signature: "impl Iterable<T> for Window<T>", methods: ["scores.Window.iter"]}],
  };
  const field = {
    ...base, id: "scores.Window.limit", group: container.id, name: "limit", kind: "field",
    signature: "let limit: int", inferred: true,
  };
  const cursor = {
    ...base, id: "scores.Window.iter", group: container.id, name: "iter", kind: "method",
    signature: "fn iter() -> Iterator<T>", qualifiedSignatures: ["Window::iter(self: Window<T>, /) -> Iterator<T>"],
    docs: "# Examples\n~~~u\nlet step = window.iter()\n~~~",
  };
  const unrelated = {...base, id: "scores.T", kind: "class", name: "T", signature: "pub class T"};
  const reply = {...base, id: "scores.Reply", kind: "enum", name: "Reply", signature: "pub enum Reply"};
  const value = {...base, id: "scores.Reply.Value", group: reply.id, kind: "variant", name: "Value",
    signature: "Value(int)", qualifiedSignatures: ["Reply::Value(int, /) -> Reply"]};
  const pending = {...base, id: "scores.Reply.Pending", group: reply.id, kind: "variant", name: "Pending",
    signature: "Pending", qualifiedSignatures: ["Reply::Pending: Reply"]};
  const project = {name: "Scores", version: "0.1.0", overview: "scores",
    docs: "See [our mapping](map), [build](Window()), [ready](Reply::Value()), [wait](Reply::Pending) and [invalid](Reply::Pending()).",
    items: [local, container, field, cursor, unrelated, reply, value, pending]};
  await page.setContent(replaceData(replaceData(html, "doc-data", project), "std-data", library));
  const find = selector => page.locator(selector);
  const hash = () => page.evaluate(() => location.hash);
  assert.equal(await find("#article .entries a.name").count(), project.items.length);
  assert.deepEqual(await links(find("#article > p a")), [href(local), href(container), href(value), href(pending)]);
  const classRow = find("#article .entries li").filter({has: find('a.name[href="#scores.Window"]')});
  const declaration = [container.signature, container.constructorSignature];
  assert.deepEqual(await classRow.locator(".declaration").allTextContents(), declaration);
  assert.equal(await classRow.locator('a[href="#scores.T"]').count(), 0);
  await find("#search").fill(container.constructorSignature);
  const result = find("#matches > li").first();
  assert.deepEqual(await result.locator(".declaration").allTextContents(), declaration);
  await result.locator(".copy").click();
  assert.equal(await page.evaluate(() => window.copied), declaration.join("\n"));
  await find("#search").fill("Window()");
  assert.equal(await result.locator(".name").getAttribute("href"), href(container));
  await page.keyboard.press("Enter");
  await find("#article .implementation").waitFor();
  assert.equal(await find("#article > .constructor-form .form-label").textContent(), "Constructor");
  assert.equal(await find("#article > .constructor-form code").textContent(), container.constructorSignature);
  await page.getByRole("button", {name: "Copy constructor signature"}).click();
  assert.equal(await page.evaluate(() => window.copied), container.constructorSignature);
  assert.equal(await find(".implementation .declaration").textContent(), container.implementations[0].signature);
  assert.equal(await find(".implementation .type[href='#std:Iterable']").textContent(), "Iterable");
  assert.equal(await find(".implementation .related a").getAttribute("href"), "#scores.Window/method.iter");
  assert.equal(await find(".member-heading [href='#scores.T']").count(), 0, "generic parameters shadow type names");
  assert.equal(await find(".member-heading [href='#std:Iterator']").textContent(), "Iterator");
  assert.equal(await find(".member-heading [href='#std:int']").textContent(), "int");
  assert.equal(await find(".member-meta .kind").textContent(), "Inferred type");
  assert.equal(await find("#article .source-link[href]").count(), 0);
  await find(".implementation .related a").click();
  await page.waitForFunction(() => location.hash === "#scores.Window/method.iter");
  await find('.member-heading .name[href="#scores.Window.limit"]').click();
  await find('#sidebar [aria-current][href="#scores.Window.limit"]').waitFor();
  assert.equal(await find("#article .signature code").textContent(), field.signature);
  assert.ok(await find("#article .title").textContent().then(text => text.includes("Inferred type")));
  await page.evaluate(() => { location.hash = "#Window()"; });
  await page.waitForFunction(() => location.hash === "#scores.Window");
  await page.evaluate(() => { location.hash = "#Reply::Value()"; });
  await page.waitForFunction(() => location.hash === "#scores.Reply.Value");
  assert.equal(await find("#article > .qualified .form-label").textContent(), "Qualified constructor");
  await find("h1 .owner").click();
  await find("#article .members").waitFor();
  const unit = find(".member").filter({has: find('[data-slug="variant.Pending"]')});
  assert.equal(await unit.locator(".qualified .form-label").textContent(), "Qualified value");
  assert.equal(await unit.locator(".qualified code").textContent(), pending.qualifiedSignatures[0]);
  await page.evaluate(() => { location.hash = "#Reply::Pending"; });
  await page.waitForFunction(() => location.hash === "#scores.Reply.Pending");
  assert.equal(await find("#article > .qualified .form-label").textContent(), "Qualified value");
  await page.evaluate(() => { location.hash = "#Reply::Pending()"; });
  await find("#article h1").filter({hasText: "Item not found"}).waitFor();
  await find("#search").fill("Reply::Value()");
  assert.deepEqual(await result.locator(".declaration").allTextContents(), value.qualifiedSignatures);
  await find("#search").fill("Reply::Pending()");
  assert.equal(await find("#matches .name").count(), 0);
  await find(".home-link").click();
  assert.equal(await page.getByRole("link", {name: "our mapping"}).getAttribute("href"), "#scores.map");
  await find('#article .entries .name[href="#scores.map"]').click();
  await find('#article .name[href="#std:map"]').waitFor();
  assert.equal(await page.getByRole("link", {name: "Local", exact: true}).getAttribute("href"), "#scores.map");
  assert.equal(await page.getByRole("link", {name: "Convert", exact: true}).getAttribute("href"), "#std:prelude.str/examples");
  await page.getByRole("link", {name: "An example", exact: true}).click();
  await find('#sidebar [aria-current][href="#std:Array.push"]').waitFor();
  assert.equal(await hash(), "#std:Array.push/examples");
  assert.equal(await find("#article h1").textContent(), "Array::push");
  await find("#search").fill("Array.deepCopy");
  assert.equal(await hash(), "#std:?q=Array.deepCopy");
  assert.equal(await find("#matches .name").first().getAttribute("href"), "#std:Array.deepCopy");
  await page.keyboard.press("Enter");
  await find('#contents a[href="#std:Array.deepCopy/source"]').click();
  await find(".source[open]").waitFor();
  await page.getByRole("link", { name: "Back to project" }).click();
  await find("#article h1").filter({ hasText: "Scores" }).waitFor();
  await find("#search").fill("deepCopy");
  assert.equal(await find("#matches .name").count(), 0);
  await page.goBack();
  await find("#results").waitFor({state: "hidden"});
  await page.goBack();
  await find(".source[open]").waitFor();
  assert.equal(await hash(), "#std:Array.deepCopy/source");
  await find(".home-link").click();
  await find("#article h1").filter({ hasText: library.name }).waitFor();
  await find('#contents a[href="#std:/group-Array"]').waitFor();
  await page.close();
}

// Walk every rendered declaration, including pages in a project's independent
// library index. This catches dropped See also rows as well as dead fragments.
async function checkAllPages(browser, html, errors) {
  const page = await offlinePage(browser, errors);
  await page.setContent(html);
  const {pages, links, problems} = await page.evaluate(async () => {
    const read = id => JSON.parse(document.getElementById(id).textContent);
    const catalogs = [["", read("doc-data")]];
    const library = read("std-data");
    if (library) catalogs.push(["std:", library]);
    const seen = new Map();
    const links = [];
    const problems = [];
    let pages = 0;

    async function visit(hash, item) {
      if (hash) {
        const ready = new Promise(resolve => window.addEventListener("hashchange", resolve, {once: true}));
        location.hash = hash;
        await ready;
      }
      const article = document.getElementById("article");
      const text = selector => article.querySelector(selector)?.textContent;
      seen.set(hash, new Set([...article.querySelectorAll("[data-slug]")].map(el => el.dataset.slug)));
      for (const link of document.querySelectorAll("#article a, #contents a")) {
        const href = link.getAttribute("href");
        if (!href.startsWith("#")) problems.push([hash, "external link", href]);
        else links.push([hash, href.slice(1)]);
      }
      if (document.documentElement.scrollWidth > innerWidth) problems.push([hash, "page overflow"]);
      if (!item) return;
      pages++;
      const title = item.qualifiedSignatures?.length ? item.id.replace(/\.([^.]+)$/, "::$1") : item.id;
      if (text("h1") !== title) problems.push([hash, "title", title, text("h1")]);
      if (document.querySelector("#sidebar [aria-current]")?.getAttribute("href") !== "#" + hash)
        problems.push([hash, "sidebar selection"]);
      const compare = (selector, values) => {
        const found = Array.from(article.querySelectorAll(selector), element => element.textContent);
        if (JSON.stringify(found) !== JSON.stringify(values)) problems.push([hash, selector, found, values]);
      };
      compare(":scope > .signature:not(.qualified,.constructor-form) .declaration", [item.signature, ...(item.overloads || [])].filter(Boolean));
      compare(":scope > .signature.constructor-form .declaration", [item.constructorSignature].filter(Boolean));
      compare(":scope > .signature.qualified .declaration", item.qualifiedSignatures || []);
      compare(":scope > .chain-disclosure .chain-receiver", (item.chainSignatures || []).map(form => form.receiver));
      compare(":scope > .chain-disclosure .declaration", (item.chainSignatures || []).map(form => form.signature));
      const receiver = item.qualifiedSignatures?.some(line => /\(\s*self\s*:/.test(line));
      const note = !receiver ? undefined :
        item.effects.includes("View") ? "Pass &value as self for a view of the original." :
        item.effects.includes("Mutates") ? "Pass &value as self to change the original." : undefined;
      if (text(":scope > .qualified .receiver-note") !== note) problems.push([hash, "receiver hint"]);
      if (item.kind === "variant") {
        const label = item.qualifiedSignatures?.some(line => line.includes("(")) ? "Qualified constructor" : "Qualified value";
        if (text(":scope > .qualified .form-label") !== label) problems.push([hash, "variant form", label]);
      }
      compare(":scope > .implementation .declaration", (item.implementations || []).map(impl => impl.signature));
      const headings = article.querySelectorAll("[data-slug]");
      if (seen.get(hash).size !== headings.length) problems.push([hash, "duplicate heading"]);
      if (item.inferred && !article.querySelector(".title")?.textContent.includes("Inferred type"))
        problems.push([hash, "inferred type"]);
      if (item.intrinsic && item.source.code && !article.querySelector(".source-note"))
        problems.push([hash, "intrinsic declaration"]);
      if (item.kind === "method" && !item.qualifiedSignatures?.length) problems.push([hash, "missing qualified signature"]);
      if (item.source.code && text(".source code") !== item.source.code) problems.push([hash, "source"]);
      if (item.alias && !article.querySelector(".alias a")) problems.push([hash, "alias"]);
      const related = article.querySelectorAll('[data-slug="see-also"] + ul .name');
      if (related.length !== item.related.length) problems.push([hash, "see also", item.related]);
    }

    for (const [prefix, reference] of catalogs) {
      await visit(prefix);
      for (const item of reference.items) await visit(prefix + encodeURIComponent(item.id), item);
    }
    for (const [from, href] of links) {
      const [page, slug] = href.split("/");
      if (!seen.has(page) || (slug && !seen.get(page).has(decodeURIComponent(slug))))
        problems.push([from, "broken link", href]);
    }
    return {pages, links: links.length, problems};
  });
  await page.close();
  assert.deepEqual(problems, []);
  console.log("Verified " + pages + " declaration pages and " + links + " links.");
}

async function check(browser, html, output, project) {
  const errors = [];
  const page = await offlinePage(browser, errors);
  const find = selector => page.locator(selector);
  async function capture(name) {
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
      "Horizontal page overflow on " + name);
    if (output) await page.screenshot({path: path.join(output, name + ".png")});
  }
  async function checkToken(container, token) {
    const fits = await container.locator(".declaration span").evaluateAll((spans, token) => {
      const tokens = spans.filter(span => span.textContent === token);
      return tokens.length > 0 && tokens.every(span =>
        span.getBoundingClientRect().height <= parseFloat(getComputedStyle(span).lineHeight) + 1);
    }, token);
    assert.ok(fits, "Expected " + token + " to stay on one line");
  }

  // Feed the generated bytes directly to an offline page. This also works
  // in managed browser installations that disallow navigating to file URLs.
  await page.setContent(html);
  const data = JSON.parse(await find("#doc-data").textContent());
  const method = data.items.find(item => item.id === "Dict.getOrInsert");
  assert.ok(method?.alternateNames.includes("Dict.get_or_insert"));
  assert.match(method.signature, /fn getOrInsert\(key: K, default: V, \/\) -> V/);
  assert.match(method.qualifiedSignatures[0], /Dict::getOrInsert\(self: Dict<K, V>, key: K, default: V, \/\) -> V/);
  assert.ok(!data.items.some(item => item.alias || item.id === "Array.append" || item.id === "Dict.get_or_insert"));
  assert.ok(method?.source?.code && method.effects?.includes("Mutates"), "Expected a documented dictionary mutator");
  assert.equal(await find('head link[rel*="icon" i], header .brand, header .logo, header img, header a svg, header canvas').count(), 0);
  assert.ok(await find("header .home-link").evaluate(a =>
    a.children.length === 0 && !!a.textContent.trim() && getComputedStyle(a).backgroundImage === "none"));
  assert.equal(await find("#article h1").textContent(), data.name);
  assert.equal(await find("#article .entries .name").count(), data.items.length);
  const groups = [...new Set(data.items.map(item => item.group))];
  const outline = await find("#article [data-slug]").evaluateAll(headings =>
    headings.map(h => [h.dataset.slug, h.tagName]));
  assert.deepEqual(outline.map(([slug]) => slug).sort(), groups.map(name => "group-" + name).sort());
  assert.deepEqual(await links(find("#contents a")), outline.map(([slug]) => "#/" + encodeURIComponent(slug)));
  let category;
  for (const [slug, level] of outline) {
    const name = slug.slice("group-".length);
    if (level === "H2") category = name;
    else assert.equal(data.items.find(item => item.id === name)?.group, category, "wrong parent for " + name);
  }
  assert.equal(await find("#article > figure, #article > ul:not(.entries)").count(), 0);
  assert.ok(await find("#article a").evaluateAll(links => links.every(a => a.getAttribute("href").startsWith("#"))));
  await capture("overview");
  const some = data.items.find(item => item.id === "Option.Some");
  const none = data.items.find(item => item.id === "Option.None");
  assert.match(some.qualifiedSignatures[0], /^Option::Some\(.*\) -> Option<T>$/);
  assert.equal(none.qualifiedSignatures[0], "Option::None: Option<T>");
  const variantRow = find("#article .entries li").filter({has: find('a.name[href="#Option.None"]')});
  assert.deepEqual(await variantRow.locator(".declaration").allTextContents(), [none.signature, ...none.qualifiedSignatures]);
  const lookup = find("#search");
  const map = data.items.find(item => item.id === "map");
  assert.ok(map.overloads.length >= 1);
  for (const [name, id] of [
    ["int", "int"], ["int()", "prelude.int"], ["Option::Some()", "Option.Some"],
    ["prelude.map", "map"], ["prelude.len()", "len"], ["Prelude.prin", "print"],
    [map.overloads[0], "map"],
    ...["int.div", "Option.isSome", "Or"].map(id => [data.items.find(item => item.id === id).signature, id]),
  ]) {
    await lookup.fill(name);
    assert.equal(await find("#matches .name").first().getAttribute("href"), "#" + id, name);
  }
  await lookup.fill(none.qualifiedSignatures[0]);
  assert.equal(await find("#matches .name").first().getAttribute("href"), href(none));
  await find("#matches li").first().locator(".copy").click();
  assert.equal(await page.evaluate(() => window.copied), none.qualifiedSignatures[0]);
  await page.evaluate(() => { location.hash = "#int()"; });
  await page.waitForFunction(() => location.hash === "#prelude.int");
  await find(".home-link").click();
  await find("#article h1:not(.item)").waitFor();
  // The landing page, type page, search and dedicated declaration use
  // exactly the same forms, including keyword separators and overloads.
  const mapRow = find("#article .entries li").filter({has: find('a.name[href="#map"]')});
  assert.deepEqual(await mapRow.locator(".declaration").allTextContents(), forms(map));
  assert.ok(await mapRow.locator('a.type[href="#Iterator"]').count() > 0);
  await mapRow.locator("a.name").click();
  await find('#sidebar [aria-current][href="#map"]').waitFor();
  assert.deepEqual(await find("#article > .signature code").allTextContents(), forms(map));
  await page.getByRole("button", {name: "Copy signature", exact: true}).click();
  assert.equal(await page.evaluate(() => window.copied), forms(map).join("\n"));
  await checkToken(find("#article > .signature"), "->");
  await capture("overloads");
  const single = map.chainSignatures.find(form => form.receiver === "items: Iterable<T>");
  const paired = map.chainSignatures.find(form => form.receiver === "left: Iterable<A>");
  assert.match(single.signature, /^items\.map\(function: fn\(T\) -> U,/);
  assert.match(paired.signature, /^left\.map\(function: fn\(A, B\) -> U, right: Iterable<B>,/);
  const disclosure = find(".chain-disclosure");
  await disclosure.locator("summary").click();
  assert.ok(await disclosure.locator(".chains").isHidden());
  await disclosure.locator("summary").click();
  await disclosure.locator(".chain-row").filter({hasText: paired.receiver}).locator(".copy").click();
  assert.equal(await page.evaluate(() => window.copied), chainText(paired));

  await find('#article > .signature a.type[href="#Iterator"]').first().click();
  const listing = find("#article > .chains");
  for (const id of ["Iterator", "Iterable"]) {
    const owner = data.items.find(item => item.id === id);
    const ids = owner.chainedFunctions;
    assert.ok(ids.includes("map") && ids.includes("sum"));
    assert.equal(ids.includes("iter"), id === "Iterator");
    await find('#contents a[href="#' + id + '/chained-calls"]').click();
    await page.waitForFunction(id => location.hash === "#" + id + "/chained-calls", id);
    assert.equal(await page.evaluate(() => document.activeElement.dataset.slug), "chained-calls");
    assert.equal(await find(".members").locator('.name[href="#map"]').count(), 0);
    const rows = ids.map(key => data.items.find(item => item.id === key));
    const chains = rows.flatMap(item => item.chainSignatures);
    assert.deepEqual(await listing.locator(".chain-receiver").allTextContents(), chains.map(form => form.receiver));
    assert.deepEqual(await listing.locator(".declaration").allTextContents(), chains.map(form => form.signature));
    assert.deepEqual(await links(listing.locator(".name")), rows.flatMap(item => item.chainSignatures.map(() => href(item))));
    assert.ok(chains.some(form => form.receiver === "items: Iterable<int>" && form.signature.startsWith("items.sum(")));
    if (id === "Iterator") {
      await capture("chained-calls");
      await listing.locator('.chain-receiver a[href="#Iterable"]').first().click();
    }
  }
  await listing.locator('.name[href="#map"]').first().click();
  await disclosure.waitFor();
  const top = find("#matches > li").first();
  for (const query of ["left.map", paired.signature, chainText(paired).replace("\n", " "), chainText(paired).replace("\n", "")]) {
    await lookup.fill(query);
    assert.equal(await top.locator(".name").getAttribute("href"), href(map), query);
    assert.deepEqual(await top.locator(".declaration").allTextContents(), [paired.signature]);
    assert.equal(await top.locator(".chain-receiver").textContent(), paired.receiver);
  }
  await top.locator(".copy").click();
  assert.equal(await page.evaluate(() => window.copied), chainText(paired));
  await lookup.fill(".map()");
  assert.deepEqual(await top.locator(".declaration").allTextContents(), map.chainSignatures.map(form => form.signature));
  const sum = data.items.find(item => item.id === "sum");
  const integerSum = sum.chainSignatures.find(form => form.signature.endsWith(" -> int"));
  await lookup.fill(integerSum.signature);
  assert.deepEqual(await top.locator(".chain-receiver").allTextContents(), [integerSum.receiver]);
  await lookup.fill("Iterable.iter");
  assert.equal(await top.locator(".name").getAttribute("href"), "#Iterable.iter");
  await lookup.fill("prelude.map");
  assert.deepEqual(await top.locator(".declaration").allTextContents(), forms(map));
  await find(".home-link").click();
  await find('#article .name[href="#Dict"]').click();
  await find('#contents a[href="#Dict/members"]').waitFor();
  const dict = data.items.find(item => item.id === "Dict");
  assert.equal(await find("#article > .signature code").textContent(), dict.signature);
  assert.equal(dict.signature, "class Dict<K, V>");
  const children = data.items.filter(item => /^Dict\.[^.]+$/.test(item.id));
  assert.deepEqual(await links(find(".members .member-heading .name")), children.map(href));
  assert.equal(await find("#contents .member-link").count(), children.length);
  assert.equal(await find('#contents .member-link[href*="examples"]').count(), 0);
  const member = find(".member").filter({has: find('[data-slug="method.getOrInsert"]')});
  assert.equal(await member.locator(".member-heading .declaration").textContent(), method.signature);
  assert.deepEqual(await member.locator(".qualified code").allTextContents(), method.qualifiedSignatures);
  assert.equal(await member.locator(".receiver-note").textContent(), "Pass &value as self to change the original.");
  assert.ok(await member.locator("figure code").count());
  await capture("type");
  await find(".fold").click();
  assert.equal(await find(".member-docs[open]").count(), 0);
  await capture("type-collapsed");
  await find('#contents a[href="#Dict/method.getOrInsert"]').click();
  await member.locator(".member-docs[open]").waitFor();
  assert.equal(await page.evaluate(() => location.hash), "#Dict/method.getOrInsert");
  assert.ok(await member.locator(".member-heading").evaluate(node =>
    node.getBoundingClientRect().top >= document.querySelector("header").getBoundingClientRect().bottom));
  await capture("member");
  await member.locator(".member-heading .copy").click();
  assert.equal(await page.evaluate(() => window.copied), method.signature);
  await member.locator('[data-slug="method.getOrInsert.examples"] .permalink').click();
  await page.waitForFunction(() => location.hash === "#Dict/method.getOrInsert.examples");
  assert.ok(await member.locator("figure").first().isVisible());
  await capture("member-example");
  await member.locator(".member-heading .name").click();
  await find('#sidebar [aria-current][href="#Dict.getOrInsert"]').waitFor();
  await find('#article .qualified a.type[href="#Dict"]').first().click();
  await find("#article .members").waitFor();
  await page.evaluate(() => { location.hash = "#Dict.get_or_insert/examples"; });
  await page.waitForFunction(() => location.hash === "#Dict.getOrInsert/examples");
  assert.equal(await find("#article h1").textContent(), title(method));
  await page.evaluate(() => { location.hash = "#Dict::getOrInsert"; });
  await page.waitForFunction(() => location.hash === "#Dict.getOrInsert");

  const search = find("#search");
  await page.keyboard.press("/");
  assert.ok(await search.evaluate(node => document.activeElement === node));
  await page.keyboard.press("ArrowDown");
  const first = find("#matches .name").first();
  assert.ok(await first.evaluate(node => document.activeElement === node));
  await page.keyboard.press("ArrowDown");
  assert.ok(await find("#matches .name").nth(1).evaluate(node => document.activeElement === node));
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("ArrowUp");
  assert.ok(await search.evaluate(node => document.activeElement === node));
  await page.keyboard.press("ArrowUp");
  assert.ok(await find("#matches .name").last().evaluate(node => document.activeElement === node));
  await page.keyboard.press("s");
  assert.ok(await search.evaluate(node => document.activeElement === node));
  await search.fill("map");
  const firstRow = find("#matches li").first();
  await firstRow.locator(".copy").click();
  assert.equal(await page.evaluate(() => window.copied), forms(map).join("\n"));
  await search.fill("Dict.get_or_insert");
  assert.equal(await find("#matches .name").first().getAttribute("href"), href(method));
  await search.fill("Dict::getOrInsert");
  assert.deepEqual(await firstRow.locator(".declaration").allTextContents(), method.qualifiedSignatures);
  assert.equal(await firstRow.locator(".receiver-note").textContent(), "Pass &value as self to change the original.");
  await capture("qualified-search");
  await firstRow.locator(".copy").click();
  assert.equal(await page.evaluate(() => window.copied), method.qualifiedSignatures.join("\n"));
  await search.fill("Dict::asValues");
  assert.equal(await firstRow.locator(".receiver-note").textContent(), "Pass &value as self for a view of the original.");
  await search.fill(method.id);
  assert.deepEqual(await firstRow.locator(".declaration").allTextContents(), forms(method));
  assert.equal(await firstRow.locator(".receiver-note").count(), 0);
  await firstRow.locator(".copy").click();
  assert.equal(await page.evaluate(() => window.copied), method.signature);
  await search.focus();
  const searchHash = await page.evaluate(() => location.hash);
  assert.equal(await first.getAttribute("href"), href(method));
  await page.keyboard.press("ArrowDown");
  assert.ok(await first.evaluate(node => document.activeElement === node));
  await page.keyboard.press("Enter");
  await find("#article h1.item").waitFor();
  await page.goBack();
  await find("#results").waitFor();
  assert.equal(await page.evaluate(() => location.hash), searchHash);
  assert.equal(await search.inputValue(), method.id);
  assert.equal(await first.getAttribute("href"), href(method));
  await page.goForward();
  await find("#article h1.item").waitFor();
  assert.equal(await find("#article h1").textContent(), title(method));
  assert.deepEqual(await find("#article > .signature:not(.qualified) code").allTextContents(), forms(method));
  assert.deepEqual(await find("#article > .signature.qualified code").allTextContents(), method.qualifiedSignatures);
  await page.getByRole("button", {name: "Copy qualified signature", exact: true}).click();
  assert.equal(await page.evaluate(() => window.copied), method.qualifiedSignatures.join("\n"));
  assert.deepEqual(await find(".badge").allTextContents(), method.effects);
  assert.equal(await find("#sidebar [aria-current]").getAttribute("href"), href(method));
  assert.ok(method.related.length > 0);
  for (const id of method.related) {
    assert.ok(await find('#article .entries .name[href="#' + id + '"]').isVisible(), id);
  }
  await capture("method");
  await find('#contents a[href="' + href(method) + '/examples"]').click();
  const block = find("#article > figure").first();
  await block.locator(".copy").click();
  assert.equal(await page.evaluate(() => window.copied), await block.locator("code").textContent());

  const sourceHref = href(method) + "/source";
  assert.equal(await find(".source-link").getAttribute("href"), sourceHref);
  assert.equal(await find('[data-slug="source"] .permalink').getAttribute("href"), sourceHref);
  await find(".source-link").click();
  await find(".source[open]").waitFor();
  assert.equal(await page.evaluate(() => location.hash), sourceHref);
  await page.getByRole("button", {name: "Copy source"}).click();
  assert.equal(await page.evaluate(() => window.copied), method.source.code);
  await page.reload();
  await page.setContent(html);
  assert.ok(await find(".source[open]").isVisible());
  assert.equal(await find(".source code").textContent(), method.source.code);
  await page.emulateMedia({colorScheme: "dark"});
  await find("html[data-theme=dark]").waitFor();
  await capture("dark");
  await find("#theme").selectOption("light");
  assert.equal(await find("html").getAttribute("data-theme"), "light");

  await find("#main").focus();
  await page.keyboard.press("s");
  assert.ok(await search.evaluate(node => document.activeElement === node));
  await search.fill("inserts and returns");
  assert.ok(await find('#matches .name[href="' + href(method) + '"]').isVisible());
  await search.fill(method.effects[0]);
  assert.ok(await find('#matches .name[href="' + href(method) + '"]').isVisible());
  await find("#reset").click();
  await find("#kind").selectOption(method.kind);
  await find("#group").selectOption(method.group);
  await find("#effect").selectOption(method.effects[0]);
  const expected = data.items.filter(item => item.kind === method.kind && item.group === method.group
    && item.effects?.includes(method.effects[0]));
  assert.deepEqual(await links(find("#matches .name")), expected.map(href));
  await capture("filters");
  await search.fill("prelude.map");
  assert.equal(await find('#matches .name[href="#map"]').count(), 0, "An exact match must respect filters");
  await search.fill("<img src=x onerror=alert(0)>");
  assert.equal(await find("#matches img, #matches .name").count(), 0);
  await page.keyboard.press("Escape");
  await find("#results").waitFor({state: "hidden"});

  await page.setViewportSize({width: 820, height: 900});
  await find("#main #outline summary").click();
  await find("#main #contents a").first().waitFor();
  await capture("tablet");
  await page.setViewportSize({width: 390, height: 844});
  await find("#drawer #sidebar").waitFor({state: "attached"});
  await page.evaluate(hash => { location.hash = hash; }, href(method));
  await page.waitForFunction(expected => location.hash === expected, href(method));
  await page.reload();
  await page.setContent(html);
  assert.equal(await find("#article h1").textContent(), title(method));
  await capture("mobile");
  await find("#menu").click();
  await find("#drawer[open]").waitFor();
  await capture("menu");
  await page.keyboard.press("Escape");
  await find("#drawer").waitFor({state: "hidden"});
  assert.ok(await find("#menu").evaluate(button => document.activeElement === button));
  await page.keyboard.press("Enter");
  await find("#drawer[open]").waitFor();
  await find("#drawer .overview").click();
  await find("#drawer").waitFor({state: "hidden"});
  await find("#article h1:not(.item)").waitFor();
  await page.setViewportSize({width: 320, height: 640});
  await checkToken(find("#article .entries li").filter({has: find('a.name[href="#print"]')}), '" "');
  await capture("narrow");
  await find('#article .name[href="#Dict"]').click();
  await find("#article .members").waitFor();
  await find(".fold").click();
  await find("#menu").click();
  await find("#drawer #outline summary").click();
  await find('#drawer #contents a[href="#Dict/method.getOrInsert"]').click();
  await find("#drawer").waitFor({state: "hidden"});
  await member.locator(".member-docs[open]").waitFor();
  await page.waitForFunction(() => location.hash === "#Dict/method.getOrInsert");
  assert.equal(await page.evaluate(() => document.activeElement.dataset.slug), "method.getOrInsert");
  assert.ok(await member.locator(".member-heading").evaluate(node =>
    node.getBoundingClientRect().top >= document.querySelector("header").getBoundingClientRect().bottom));
  assert.ok(await find("code.declaration").evaluateAll(nodes => nodes.every(node => node.scrollWidth <= node.clientWidth + 1)));
  await capture("mobile-member");
  await member.locator(".member-heading .source-link").click();
  await find(".source[open]").waitFor();
  assert.equal(await page.evaluate(() => location.hash), sourceHref);
  await page.goBack();
  await member.locator(".member-docs[open]").waitFor();
  assert.equal(await page.evaluate(() => location.hash), "#Dict/method.getOrInsert");
  await search.fill("Dict::get");
  const get = data.items.find(item => item.id === "Dict.get");
  assert.ok(get.qualifiedSignatures.length > 1);
  assert.deepEqual(await find("#matches li").first().locator(".declaration").allTextContents(), get.qualifiedSignatures);
  await checkToken(firstRow, "->");
  await firstRow.locator(".copy").click();
  assert.equal(await page.evaluate(() => window.copied), get.qualifiedSignatures.join("\n"));
  await capture("mobile-search");
  await page.evaluate(() => { location.hash = "#Iterator/chained-calls"; });
  await listing.waitFor();
  assert.ok(await listing.locator(".chain-form code").evaluateAll(nodes => nodes.every(node =>
    node.scrollWidth <= node.clientWidth + 1)));
  await capture("mobile-chained-calls");

  await checkUntrustedDocs(browser, html, method, errors);
  await checkProjectLinks(browser, html, data, errors);
  await checkAllPages(browser, html, errors);
  if (project) await checkAllPages(browser, fs.readFileSync(project, "utf8"), errors);
  assert.deepEqual(errors, []);
  console.log("Verified the offline U reference with " + data.items.length + " items.");
}

async function main() {
  const [, , file, output, project] = process.argv;
  assert.ok(file, "Pass the generated index.html and an optional screenshot directory");
  const html = fs.readFileSync(file, "utf8");
  if (output) fs.mkdirSync(output, {recursive: true});
  const browser = await chromium.launch({
    chromiumSandbox: true, executablePath: process.env.CHROMIUM_PATH,
  });
  try { await check(browser, html, output, project); }
  finally { await browser.close(); }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
