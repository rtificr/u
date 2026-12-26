// Expand the simple numbered placeholders used by the shipped starter
// snippets. Analyze the defaults with the actual CLI, without importing Python.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");
const { test } = require("node:test");
const snippets = require("../syntaxes/u.snippets.json");

const target = process.env.CARGO_TARGET_DIR || path.resolve(__dirname, "../../..", "target");
const cli = path.resolve(process.env.U_CLI || path.join(target, "debug", process.platform === "win32" ? "ulang.exe" : "ulang"));

function expand(body) {
  const fields = new Map([["0", ""]]);
  return body.join("\n").replace(/\\([\\$}])|\$\{(\d+):([^{}$]+)\}|\$(\d+)/g, (_, escape, id, value, reference) => {
    if (escape) return escape;
    if (reference) {
      assert.ok(fields.has(reference), "Missing placeholder " + reference);
      return fields.get(reference);
    }
    assert.equal(Number(id), fields.size);
    fields.set(id, value);
    return value;
  });
}

const examples = {
  uufcs: ["print(words)", "[red, blue, green]"],
  uoption: ["print(count)", "3"],
  uswap: ["print(left, right)", "2 1"],
  ustream: ["print(first, batches.collect())", "[3, 0] [[7]]"],
  ulabels: ["print(labels)", "[red, blue]"],
  ugen: ["print(squares)", "[1, 4, 9, 16]"],
  ugenfn: ["print(samples(3).collect())", "[(0, 0), (1, 1), (2, 4)]"],
  uyieldfrom: ["print(chain([1, 2], [3, 4]).collect())", "[1, 2, 3, 4]"],
};

for (const { prefix, body } of Object.values(snippets)) {
  test("check " + prefix + " with its default tab stops", t => {
    const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "u-snippet-"));
    t.after(() => fs.rmSync(cwd, { recursive: true, force: true }));
    const input = expand(body);
    assert.doesNotMatch(input, /\$/);
    if (prefix === "uraw") assert.ok(input.includes("rf'''{metric}=(\\d+\\.\\d+)'''"), input);
    if (prefix === "utext") assert.ok(input.includes('f"""{label}\n{value:.4f}"""'), input);
    let example = examples[prefix];
    if (prefix === "udocmod") assert.match(input, /^##! \S/);
    if (prefix === "udocsee") assert.match(input, /^## @see \w+$/);
    if (prefix === "udoc") {
      // A plain check skips comments. Also execute the shipped example.
      assert.match(input, /^## \S.*\n##\n## # Examples\n/);
      const fence = input.match(/\n## ```u\n## (.+)\n## ```\n## @effect \w+$/);
      assert.ok(fence, input);
      example = [fence[1], ""];
    }
    const result = spawnSync(cli, [example ? "run" : "check", "-"], {
      input: example ? input + "\n" + example[0] + "\n" : input, cwd, encoding: "utf8", timeout: 15000,
    });
    if (result.error) throw result.error;
    assert.equal(result.status, 0, result.stderr + "\n" + input);
    if (example) assert.equal(result.stdout.trim(), example[1]);
  });
}
