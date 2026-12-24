// Optional end-to-end checks. See examples/python-pytorch/README.md.
"use strict";
const assert = require("node:assert/strict");
const path = require("node:path");
const {pathToFileURL} = require("node:url");
const {chromium, webkit} = require("playwright-core");

const source = path.resolve(__dirname, "../examples/python-pytorch/mnist-web/index.html");
const file = process.argv[2] ? path.resolve(process.argv[2]) : source;

// Stylized pen paths in percent of the pad, one or more strokes per digit.
const digits = [
  [[[52,20],[39,22],[28,38],[25,59],[32,75],[45,81],[62,79],[73,62],[74,43],[67,26],[52,20]]],
  [[[51,18],[49,80]]],
  [[[26,37],[30,29],[39,23],[46,20],[64,22],[69,31],[66,42],[52,57],[27,77],[79,76]]],
  [[[26,26],[42,19],[62,20],[69,28],[66,36],[56,45],[44,47],[60,47],[72,57],[69,70],[58,79],[44,80],[28,70]]],
  [[[41,18],[23,59],[80,57]], [[64,18],[64,83]]],
  [[[70,20],[34,20],[30,47],[44,43],[63,42],[70,52],[69,66],[60,78],[46,80],[30,76]]],
  [[[65,18],[48,24],[32,45],[30,65],[37,77],[50,82],[65,77],[70,65],[65,50],[50,47],[36,51],[30,59]]],
  [[[27,22],[74,22],[56,51],[41,81]]],
  [[[48,47],[33,40],[32,27],[40,19],[55,17],[67,25],[66,36],[52,48],[36,57],[30,70],[40,81],[57,81],[71,71],[66,58],[47,47]]],
  [[[68,35],[63,23],[46,18],[32,25],[29,38],[37,50],[52,50],[66,38],[69,22],[66,52],[60,78]]],
];

async function exercise(engine, touch) {
  const browser = await engine.launch();
  try {
    const viewport = touch ? {width: 390, height: 844} : {width: 1280, height: 800};
    const page = await browser.newPage({viewport, hasTouch: touch});
    page.setDefaultTimeout(7000);
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("request", r => { if (!r.url().startsWith("file:")) errors.push(r.url()); });
    await page.goto(pathToFileURL(touch ? source : file).href);
    const winner = () => page.textContent("#digit");
    const image = () => page.locator("#input").evaluate(canvas => canvas.toDataURL());
    const click = selector => page.click(selector);
    const pad = await page.locator("#paper").boundingBox();
    const position = ([x, y]) => [pad.x + pad.width * x / 100, pad.y + pad.height * y / 100];
    const session = touch ? await page.context().newCDPSession(page) : null;
    async function dispatch(type, point) {
      const [x, y] = position(point || [0, 0]);
      await session.send("Input.dispatchTouchEvent", {type, touchPoints: point ? [{x, y}] : []});
    }

    assert.equal(await winner(), "2");
    for (const [digit, strokes] of digits.entries()) {
      await click("#clear");
      assert.equal(await winner(), "?");
      for (const stroke of strokes) {
        if (touch) {
          await dispatch("touchStart", stroke[0]);
          for (const point of stroke.slice(1)) await dispatch("touchMove", point);
          await dispatch("touchEnd");
        } else {
          await page.mouse.move(...position(stroke[0]));
          await page.mouse.down();
          for (const point of stroke.slice(1)) await page.mouse.move(...position(point));
          await page.mouse.up();
        }
      }
      assert.equal(await winner(), String(digit));
    }
    await click("#layers-button");
    assert.equal(await page.locator("#layers canvas").count(), 24);
    await click("#scores-button");
    for (let i = 0; i < 10; i++) {
      await page.locator("#samples button").nth(i).click();
      assert.equal(await winner(), String(i));
    }
    await click("#results");
    await click("details summary");
    assert.equal(await page.locator("table td").count(), 100);
    const wrong = await page.evaluate(() => MNIST_MODEL.samples.find(s => s.guess !== s.label));
    assert.ok(wrong, "Expected a misclassified scan to inspect");
    await page.selectOption("#filter", String(wrong.label));
    await click('#misses [data-id="' + wrong.id + '"]');
    assert.equal(await winner(), String(wrong.guess));
    const before = await image();
    await click("#edit");
    assert.equal(await image(), before);
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("Space");
    const edited = await image();
    assert.notEqual(edited, before);
    await page.keyboard.press("Control+z");
    assert.equal(await image(), before);
    await page.keyboard.press("Control+Shift+z");
    assert.equal(await image(), edited);
    await page.keyboard.press("Escape");
    assert.equal(await page.getAttribute("#edit", "aria-pressed"), "false");
    assert.equal(await page.evaluate(() => document.body.scrollWidth), viewport.width);
    assert.deepEqual(errors, []);
    console.log(engine.name(), touch ? "touch" : "mouse", "passed drawing, scan and pixel checks");
  } finally {
    await browser.close();
  }
}

(async () => {
  await exercise(chromium, false);
  await exercise(chromium, true);
  await exercise(webkit, false);
})().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
