// Optional real tokenizer checks. Regex tests alone cannot exercise the
// Oniguruma anchors or the rule stack carried from one line to the next.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { after, before, test } = require("node:test");
const tm = require("vscode-textmate");
const onig = require("vscode-oniguruma");
const manifest = require("../package.json");

let registry, grammar;
before(async () => {
  const { path: file, scopeName } = manifest.contributes.grammars.find(spec => spec.language === "u");
  const source = fs.readFileSync(path.resolve(__dirname, "..", file), "utf8");
  await onig.loadWASM(fs.readFileSync(require.resolve("vscode-oniguruma/release/onig.wasm")));
  registry = new tm.Registry({
    onigLib: Promise.resolve(onig),
    loadGrammar: async name => name === scopeName ? tm.parseRawGrammar(source, file) : null,
  });
  grammar = await registry.loadGrammar(scopeName);
  assert.ok(grammar, "Could not load " + scopeName);
});
after(() => registry?.dispose());

test("stream functions keep their prelude scope only on standalone calls", () => {
  for (const name of ["iter", "next", "map", "filter", "enumerate", "batched", "zip", "anyOf", "allOf", "any_of"]) {
    const source = name + "(rows) + rows." + name + "()";
    const { tokens } = grammar.tokenizeLine(source, tm.INITIAL);
    const scopes = tokens.filter(t => source.slice(t.startIndex, t.endIndex) === name)
      .map(t => t.scopes.at(-1));
    assert.equal(scopes.length, 2, source);
    assert.equal(scopes[0], "support.function.builtin.u", source);
    assert.notEqual(scopes[1], scopes[0], source);
  }
});

const keyword = "keyword.control.u";
const call = "entity.name.function.call.u";
const label = "variable.parameter.u";
const name = "meta.function.generator.u";
const comment = "comment.line.number-sign.u";

test("type-qualified calls respect labels, slices, nested expressions and format specifiers", () => {
  const accessor = "punctuation.accessor.u";
  const slice = "punctuation.separator.slice.u";
  const type = "entity.name.type.u";
  const member = "variable.other.member.u";
  const format = "constant.other.format-specifier.u";
  for (const [line, expected] of [
    ["Dict::getOrInsert(&counts, key, 0)", { Dict: type, "::": accessor, getOrInsert: call }],
    ["let item = pkg.Batch::newItem(4)", { "pkg.": "entity.name.namespace.u", Batch: type, newItem: call }],
    ["log(Option::Some(2), level: 3)", { Option: type, "::": accessor, Some: call, level: label }],
    ["names.iter().map(str::toTrimmed).collect()", { iter: call, map: call, str: type, toTrimmed: member, collect: call }],
    ["values[start::stride]", { "::": slice }],
    ["values [start::stride]", { "::": slice }],
    ["return [Option::Some(1)]", { "::": accessor, Some: call }],
    ["fn* rows() -> Iterator<int> { yield from ids[start::step] }", { "::": slice }],
    ["fn* rows() -> Iterator<int> { yield from [int::add(1, 2)] }", { "::": accessor, add: call }],
    ["values[::nextStep()]", { "::": slice, nextStep: call }],
    ["values[(int::add(i, 1))]", { int: type, "::": accessor, add: call }],
    ['f"{int::add(x, 3):04}"', { int: type, "::": accessor, add: call, ":04": format }],
    ['f"{rows[start::step]:>4}"', { "::": slice, ":>4": format }],
    ['f"{count::>5}"', { "::>5": format }],
    ["tokens.most_common(2)", { most_common: call }],
  ]) {
    const { tokens, ruleStack } = grammar.tokenizeLine(line, tm.INITIAL);
    const found = new Map(tokens.map(t => [line.slice(t.startIndex, t.endIndex), t.scopes.at(-1)]));
    for (const [text, scope] of Object.entries(expected))
      assert.equal(found.get(text), scope, line + " at " + text);
    assert.equal(ruleStack.depth, 1, line);
  }
});

test("module and declaration docs leave regular comments and strings alone", () => {
  const doc = "comment.line.documentation.u";
  const tag = "keyword.other.documentation.u";
  let state = tm.INITIAL;
  for (const [line, text, scope] of [
    ["##! Geometry", "Geometry", doc],
    ["    ## Distance", "Distance", doc],
    ["    ## ```u", "```", doc],
    ["    ## @effect literal", "@effect", doc],
    ["    ## ```", "```", doc],
    ["    ## @effect Computes", "@effect", tag],
    ["    ## @see midpoint", "@see", tag],
    ["##! ````u", "````", doc],
    ["##! ```", "```", doc],
    ["##! @see hidden", "@see", doc],
    ["##! `````", "`````", doc],
    ["##! @see visible", "@see", tag],
    ["##! ~~~~u", "~~~~", doc],
    ["##! ~~~", "~~~", doc],
    ["##! @see hidden", "@see", doc],
    ["##! ~~~~", "~~~~", doc],
    ["##! @see visible", "@see", tag],
    ["##! ~~~u", "~~~", doc],
    ["##! @alias literal", "@alias", doc],
    ["    # @see ordinary", "@see", comment],
    ["let x = 1 ## trailing", "trailing", comment],
    ['let text = """', '"""', undefined],
    ["## @alias literal", "@alias", undefined],
    ['"""', '"""', undefined],
    ["fn sample() {}", "sample", "entity.name.function.u"],
  ]) {
    const { tokens, ruleStack } = grammar.tokenizeLine(line, state);
    state = ruleStack;
    const index = line.indexOf(text);
    const { scopes } = tokens.find(t => t.startIndex <= index && index < t.endIndex);
    if (scope) assert.equal(scopes.at(-1), scope, line);
    else assert.ok(scopes.some(s => s.startsWith("string.")), line);
  }
  assert.equal(state.depth, 1);
});

// Each line lists the expected innermost scope of every yield and from.
function check(lines) {
  let state = tm.INITIAL;
  for (const [line, ...expected] of lines) {
    const { tokens, ruleStack, stoppedEarly } = grammar.tokenizeLine(line, state, 1000);
    assert.ok(!stoppedEarly, "Timed out highlighting " + line);
    state = ruleStack;
    const actual = [...line.matchAll(/\b(?:yield|from)\b/g)].map(({ index }) => {
      const token = tokens.find(t => t.startIndex <= index && index < t.endIndex);
      return token?.scopes.at(-1);
    });
    assert.deepEqual(actual, expected, line);
  }
  assert.equal(state.depth, 1, "The generator context leaked beyond its closing brace");
}

test("generator statements coexist with ordinary names, parameters, labels and strings", () => {
  check([
    ["fn yield(x: int) -> int: x", "entity.name.function.u"],
    ["fn* rows("],
    ["    yield: int, from: int", label, label],
    [") -> Iterator<int> {"],
    ["    yield (from)", keyword, name],
    ["    yield yield(2)", keyword, call],
    ["    yield from [yield(1)]", keyword, keyword, call],
    ["    yield call(yield: 1, from: 2)", keyword, label, label],
    ["    let data = {yield: from}", name, name],
    ["    data.yield(1)", call],
    ["    fn* inner() -> Iterator<int> { yield 4 }; yield from inner()", keyword, keyword, keyword],
    ['    yield f"{yield(2)}" # yield here', keyword, call, comment],
    ["    if true { yield 3 }", keyword],
    ["    else { yield 4 }", keyword],
    ["}"],
    ["yield(5)", call],
    ["class Values { fn* rows(self) -> Iterator<int> { yield from self.items } }", keyword, keyword],
    ["impl fn*(self) -> Iterator<int> for Values { yield from self.rows() }", keyword, keyword],
    ["yield(6)", call],
  ]);
});

test("ordinary compact bodies keep their meaning across line breaks in a generator", () => {
  check([
    ["fn* rows() -> Iterator<int> {"],
    ["    fn nested(a: bool) -> int: if a { yield(10) }", call],
    ["    # yield stays a call in the next branch", comment],
    [""],
    ["    else if !a { yield(20) }", call],
    ["    else { yield(30) }", call],
    ["    yield nested(false)", keyword],
    ["fn unindented() -> int: try { yield(40) }", call],
    ["except { yield(50) }", call],
    ["finally { yield(60) }", call],
    ["yield unindented()", keyword],
    ["    |x: int| if x > 0 { yield(70) }", call],
    ["    else { yield(80) }; yield 90", call, keyword],
    ["    let f = || { yield(100) }", call],
    ["    yield f()", keyword],
    ["}"],
  ]);
});

test("a continued expression ends before the next suspension point", () => {
  check([
    ["fn* rows() -> Iterator<int> {"],
    ["    let x = # yield is a call below", comment],
    [""],
    ["        yield(1)", call],
    ["    x +="],
    ["        yield(2)", call],
    ["    yield x +", keyword],
    ["        2 + # keep going"],
    ["        # another line"],
    ["        yield(3)", call],
    ["    if true &&"],
    ["        yield(4) > 0 { yield 5 }", call, keyword],
    ["    x++"],
    ["    yield x # no continuation +", keyword],
    ["    yield 3 # trailing comma,", keyword],
    ["    # end of expression ="],
    ["    yield from [4]", keyword, keyword],
    ["    let n = obj. in"],
    ["    yield (n)", keyword],
    ["    if x not in"],
    ["        yield(6) { yield 7 }", call, keyword],
    ["}"],
    ["fn* pairs() -> Iterator<(int, int)> {"],
    ["    yield 6,", keyword],
    ["        yield(7)", call],
    ["    yield 8, 9", keyword],
    ["}"],
  ]);
});
