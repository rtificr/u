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
  // Don't request permissions or overwrite a developer's system clipboard.
  await page.evaluate(() => {
    Object.defineProperty(navigator, "clipboard", {
      value: {async writeText(text) { window.copied = text; }},
    });
  });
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
    signature: "fn render() -> str", summary: "A & B \u0001 " + markup,
    docs: [
      "## Source",
      "[Manual](https://example.invalid/reference) [Unsafe](javascript:void)",
      "[Data](data:text/html,demo) [Local](file:///never-read) [Known](" + method.id + ")",
      "~~~u", example, "~~~",
    ].join("\n"),
    effects: ['Reads" data-injected="yes'], related: [], alias: "javascript:void",
    source: {path: markup, line: 1, code: example},
  };
  const fixture = {
    name: "Package <b data-injected>unsafe</b>", version: "1.0", items: [item, method],
    docs: markup + "\n\n[Open fixture](fixture.render)",
  };
  const json = JSON.stringify(fixture).replaceAll("&", "\\u0026").replaceAll("<", "\\u003c").replaceAll(">", "\\u003e");
  const slot = /(<script\b[^>]*\bid="doc-data"[^>]*>)[\s\S]*?(<\/script>)/;
  assert.match(html, slot);
  await page.setContent(html.replace(slot, (_, start, end) => start + json + end));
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
  await page.getByRole("link", {name: "Known"}).click();
  await page.locator('#sidebar [aria-current][href="' + href(method) + '"]').waitFor();
  assert.equal(await page.locator("#article h1").textContent(), method.id);
  await page.close();
}

async function checkProjectLinks(browser, html, library, errors) {
  const page = await offlinePage(browser, errors);
  const local = {
    id: "scores.sorted", name: "sorted", group: "scores", kind: "function",
    signature: "pub fn sorted() -> str", summary: "One score.",
    docs: "[Local](sorted) [Convert](str()#examples) [An example](Array.sort#examples)",
    effects: ["Computes"], related: ["prelude.sorted", "Array.sort"],
    source: {path: "scores.u", line: 5, code: ""},
  };
  const project = {name: "Scores", version: "0.1.0", overview: "scores",
    docs: "See [our ordering](sorted).", items: [local]};
  function replaceData(html, id, value) {
    const json = JSON.stringify(value).replaceAll("&", "\\u0026").replaceAll("<", "\\u003c").replaceAll(">", "\\u003e");
    const slot = new RegExp('(<script id="' + id + '"[^>]*>)[\\s\\S]*?(</script>)');
    assert.match(html, slot);
    return html.replace(slot, (_, start, end) => start + json + end);
  }
  await page.setContent(replaceData(replaceData(html, "doc-data", project), "std-data", library));
  const find = selector => page.locator(selector);
  const hash = () => page.evaluate(() => location.hash);
  assert.equal(await find("#article .entries a.name").count(), 1);
  assert.equal(await page.getByRole("link", {name: "our ordering"}).getAttribute("href"), "#scores.sorted");
  await find("#article .entries a.name").click();
  await find('#article a[href="#std:sorted"]').waitFor();
  assert.equal(await page.getByRole("link", {name: "Local", exact: true}).getAttribute("href"), "#scores.sorted");
  assert.equal(await page.getByRole("link", {name: "Convert", exact: true}).getAttribute("href"), "#std:prelude.str/examples");
  await page.getByRole("link", {name: "An example", exact: true}).click();
  await find('#sidebar [aria-current][href="#std:Array.sort"]').waitFor();
  assert.equal(await hash(), "#std:Array.sort/examples");
  assert.equal(await find("#article h1").textContent(), "Array.sort");
  await find("#search").fill("as_sorted");
  assert.equal(await hash(), "#std:?q=as_sorted");
  assert.equal(await find("#matches .name").first().getAttribute("href"), "#std:Array.as_sorted");
  await page.keyboard.press("Enter");
  await find('#contents a[href="#std:Array.as_sorted/source"]').click();
  await find(".source[open]").waitFor();
  await page.getByRole("link", { name: "Back to project" }).click();
  await find("#article h1").filter({ hasText: "Scores" }).waitFor();
  await find("#search").fill("as_sorted");
  assert.equal(await find("#matches .name").count(), 0);
  await page.goBack();
  await find("#results").waitFor({state: "hidden"});
  await page.goBack();
  await find(".source[open]").waitFor();
  assert.equal(await hash(), "#std:Array.as_sorted/source");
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
      if (text("h1") !== item.id) problems.push([hash, "title"]);
      if (document.querySelector("#sidebar [aria-current]")?.getAttribute("href") !== "#" + hash)
        problems.push([hash, "sidebar selection"]);
      if (item.signature && text(".signature code") !== item.signature) problems.push([hash, "signature"]);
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

  // Feed the generated bytes directly to an offline page. This also works
  // in managed browser installations that disallow navigating to file URLs.
  await page.setContent(html);
  const data = JSON.parse(await find("#doc-data").textContent());
  const method = data.items.find(item => item.id === "Dict.get_or_insert");
  assert.ok(method?.source?.code && method.effects?.includes("Mutates"), "Expected a documented dictionary mutator");
  assert.equal(await find('head link[rel*="icon" i], header .brand, header .logo, header img, header a svg, header canvas').count(), 0);
  assert.ok(await find("header .home-link").evaluate(a =>
    a.children.length === 0 && !!a.textContent.trim() && getComputedStyle(a).backgroundImage === "none"));
  assert.equal(await find("#article h1").textContent(), data.name);
  assert.equal(await find("#article .entries .name").count(), data.items.length);
  const groups = [...new Set(data.items.map(item => item.group))];
  assert.deepEqual(await find("#article [data-slug]").evaluateAll(headings =>
    headings.map(h => h.dataset.slug)), groups.map(name => "group-" + name));
  assert.equal(await find("#article > figure, #article > ul:not(.entries)").count(), 0);
  assert.ok(await find("#article a").evaluateAll(links => links.every(a => a.getAttribute("href").startsWith("#"))));
  await capture("overview");
  await find('#article .name[href="#Array"]').click();
  await find('#contents a[href="#Array/members"]').waitFor();
  const members = find("#article .entries").first();
  const array = data.items.filter(item => /^Array\.[^.]+$/.test(item.id));
  assert.deepEqual(await members.locator(".name").allTextContents(), array.map(item => item.name));
  await members.locator('a.name[href="#Array.append"]').click();
  await find('#article .alias a[href="#Array.push"]').waitFor();

  const search = find("#search");
  await page.keyboard.press("/");
  assert.ok(await search.evaluate(node => document.activeElement === node));
  await search.fill(method.id);
  const searchHash = await page.evaluate(() => location.hash);
  const first = find("#matches .name").first();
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
  assert.equal(await find("#article h1").textContent(), method.id);
  assert.equal(await find(".signature code").textContent(), method.signature);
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
  assert.deepEqual(await find("#matches .name").allTextContents(), expected.map(item => item.id));
  await capture("filters");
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
  assert.equal(await find("#article h1").textContent(), method.id);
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
  await capture("narrow");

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
