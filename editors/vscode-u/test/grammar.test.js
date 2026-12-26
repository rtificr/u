const assert = require("node:assert/strict");
const { test } = require("node:test");
const grammar = require("../syntaxes/u.tmLanguage.json");
const manifest = require("../package.json");

function match(rule, text) {
  return grammar.repository[rule].patterns
    .filter(pattern => pattern.match)
    .map(pattern => new RegExp(pattern.match).exec(text))
    .find(Boolean);
}

test("documentation markers and tags start a comment line", () => {
  for (const marker of ["##", "##!"]) {
    assert.equal(match("comments", marker)[1], marker);
    for (const tag of ["@effect", "@see", "@alias"]) {
      assert.deepEqual(match("comments", "    " + marker + " " + tag + " name").slice(1), [marker, tag]);
    }
  }
  for (const text of ["## @seeking", "## Text with @see", "##  @alias indented"]) {
    assert.equal(match("comments", text)[2], undefined);
  }
  for (const text of ["# ordinary", "let x = 1 ## inline", "  # ## later"]) {
    assert.equal(match("comments", text)[1], undefined);
  }
});

test("operators include unary, arithmetic, logical and matrix operations", () => {
  for (const op of ["+", "-", "*", "/", "%", "**", "@", "&", "<", ">", "<=", ">=", "==",
                    "!=", "&&", "||", "!", "=", "++", "--", "|", "->", "...", "...:",
                    "+=", "-=", "*=", "/=", "%=", "**=", "@="]) {
    assert.equal(match("operators", op)?.[0], op);
  }
  assert.equal(match("attributes", "left@right"), undefined);
  assert.equal(match("attributes", "  @decorator(option)")[1], "decorator");
});

test("aliases, keywords, exponents and generic parameters follow the lexer", () => {
  for (const word of ["for", "in", "as", "return", "impl", "extern", "with", "break", "continue",
                      "try", "except", "finally", "raise"]) {
    assert.equal(match("keywords", word)[0], word);
  }
  assert.equal(match("imports", "name as alias")[2], "alias");
  assert.equal(match("imports", "use lib.core as core")[4], "core");
  for (const number of ["2e5", "1.25E-3", "10"]) assert.equal(match("constants", number)[0], number);
  assert.equal(match("typeParameters", "a < b"), undefined);
  assert.equal(match("typeParameters", "Box<T>")[1], "T");
});

test("executing Python on file open requires explicit consent", () => {
  assert.equal(manifest.capabilities.untrustedWorkspaces.supported, false);
  assert.equal(manifest.contributes.configuration.properties["u.python.autoInspectImports"].default, false);
});

test("member names, labels and binding patterns use the right scopes", () => {
  const order = grammar.patterns.map(rule => rule.include);
  assert.ok(order.indexOf("#members") < order.indexOf("#keywords"));
  // Labels take precedence inside a parameter or call list. At statement
  // level, a compact body like "try: work()" must remain a keyword.
  const args = grammar.repository.arguments.patterns[0].patterns.map(p => p.include);
  assert.ok(args.includes("#namedArguments") && args.indexOf("#namedArguments") < args.indexOf("$self"));
  assert.ok(!order.includes("#namedArguments"));
  for (const word of ["class", "for", "with", "as", "true", "int", "try", "except", "finally", "raise"]) {
    assert.equal(match("members", "obj." + word + "()")[1], word);
    assert.equal(match("namedArguments", "run(x, " + word + ": 1)")[1], word);
  }
  assert.equal(match("members", "run(...items, ...:options)"), undefined);
  assert.equal(match("namedArguments", "fn f() -> int: 42"), undefined);
  assert.equal(match("bindings", "with mgr as stream {")[2], "stream");
  assert.equal(match("bindings", "[f(x) for x in items if x]")[2], "x");
  const tuple = grammar.repository.bindings.patterns.find(p => p.begin);
  for (const prefix of ["let", "const", "for", "as"]) {
    const [, declaration, control] = new RegExp(tuple.begin).exec(prefix + " (a, (b, c))");
    assert.equal(declaration || control, prefix);
  }
});

test("qualified calls, constructors and saved methods stay distinct from argument labels", () => {
  const order = grammar.patterns.map(rule => rule.include);
  assert.ok(order.indexOf("#qualifiedMembers") < order.indexOf("#members"));
  for (const text of ["Array::push(&rows, 3)", "pkg.Array :: push(&rows, 3)"]) {
    const [, namespace, owner, separator, member] = match("qualifiedMembers", text);
    assert.equal(namespace, text.startsWith("pkg") ? "pkg." : "");
    assert.equal(owner, "Array");
    assert.equal(separator, "::");
    assert.equal(member, "push");
  }
  assert.equal(match("qualifiedMembers", "Option::Some(3)")[4], "Some");
  assert.equal(match("qualifiedMembers", "items.map(str::toTrimmed)")[5], "toTrimmed");
  assert.equal(match("qualifiedMembers", "Array::")[3], "::");
  assert.equal(match("qualifiedMembers", "count: int"), undefined);
  assert.equal(match("namedArguments", "read(Dict::get(table, name))"), undefined);
  assert.equal(match("namedArguments", "read(label: Type::value)")[1], "label");
});

test("grouped with bindings stop before the next manager and support tuple patterns", () => {
  const order = grammar.patterns.map(rule => rule.include);
  assert.ok(order.indexOf("#contextManagers") < order.indexOf("#bindings"));
  const [group] = grammar.repository.contextManagers.patterns;
  for (const start of ["with (", "with(", "with (torch.no_grad() as x, torch.autocast() as y) {"]) {
    assert.equal(new RegExp(group.begin).exec(start)[1], "with");
  }
  assert.equal(group.end, "\\)");
  const [binding, tuple, expression] = group.patterns;
  const names = new RegExp(binding.match, "g");
  const managers = "torch.no_grad() as g, torch.autocast() as h) {";
  assert.deepEqual([...managers.matchAll(names)].map(m => m[2]), ["g", "h"]);
  for (const tail of [",", ")", " # context", ""]) {
    assert.equal(new RegExp(binding.match).exec(" as source" + tail)[2], "source");
  }
  assert.equal(binding.captures[2].patterns[0].include, "#tupleBindings");
  assert.equal(new RegExp(tuple.begin).exec("as (split, count),")[1], "as");
  assert.equal(tuple.patterns[0].include, "#tupleBindings");
  assert.equal(expression.include, "$self");
  // The original ungrouped syntax still unpacks a single entry value.
  assert.equal(match("bindings", "with mgr as a, b {")[3].trim(), "a, b");
});

test("check tasks capture absolute locations and preserve the full error message", () => {
  const matcher = manifest.contributes.problemMatchers.find(m => m.name === "u-check");
  assert.equal(matcher.fileLocation, "absolute");
  const pattern = matcher.pattern;
  for (const file of ["/tmp/demo app/main.u", "C:\\demo app\\main.u"]) {
    const message = "bad value: 2:3: error: expected int";
    const captures = new RegExp(pattern.regexp).exec(file + ":2:27: error: " + message);
    assert.equal(captures[pattern.file], file);
    assert.equal(captures[pattern.line], "2");
    assert.equal(captures[pattern.column], "27");
    assert.equal(captures[pattern.message], message);
  }
});

test("U starter snippets have distinct prefixes and a final tab stop", () => {
  const spec = manifest.contributes.snippets.find(c => c.language === "u");
  const snippets = Object.values(require("../" + spec.path));
  assert.equal(new Set(snippets.map(s => s.prefix)).size, snippets.length);
  for (const item of snippets) {
    assert.match(item.body.join("\n"), /\$\{1:/);
    assert.match(item.body.join("\n"), /\$0/);
  }
});

test("exception selectors, bindings and compact handler syntax have distinct scopes", () => {
  const typed = match("exceptions", "except builtins.ValueError as e {");
  assert.deepEqual(typed.slice(1), ["except", "builtins.ValueError", "as", "e"]);
  const fallback = match("exceptions", "} except as other {");
  assert.equal(fallback[2], undefined);
  assert.equal(fallback[4], "other");
  assert.equal(match("exceptions", "except: raise")[1], "except");
  assert.equal(match("keywords", "try: work()")[1], "try");
});

test("variadic parameters and signature separators differ from arithmetic", () => {
  for (const star of ["*", "**"]) {
    const result = match("parameters", ", " + star + "values: int");
    assert.deepEqual(result.slice(1), [star, "values"]);
  }
  assert.equal(match("parameters", "fn f(x: int, /, y: int)")[1], "/");
  assert.equal(match("parameters", "fn f(*, factor: int)")[1], "*");
  for (const expression of ["x * y", "x ** y", "x / 2", "f(...args, ...:kwargs)"]) {
    assert.equal(match("parameters", expression), undefined);
  }
});

test("fn* scopes generator statements without reserving yield or from", () => {
  const { declarations, generatorFunction, generatorBlock } = grammar.repository;
  assert.ok(declarations.patterns.some(rule => rule.include === "#generatorFunction"));
  const header = new RegExp(generatorFunction.begin);
  for (const source of ["fn* rows()", "fn *rows<T>(xs: [T])", "class Data { fn* rows(self)"]) {
    assert.deepEqual(header.exec(source).slice(1), [undefined, "fn", "*", "rows"]);
  }
  assert.deepEqual(header.exec("impl fn*(self) -> Iterator<int> for X").slice(1), ["impl", "fn", "*", undefined]);
  assert.equal(generatorFunction.beginCaptures[4].name, "entity.name.function.u");
  assert.equal(match("generatorFunction", "-> Iterator<(int, int)>")[0], "Iterator");
  for (const word of ["yield", "from"]) {
    assert.doesNotMatch("fn " + word + "(x: int)", header);
    assert.equal(match("declarations", "fn " + word + "(x: int)")[2], word);
    assert.equal(match("keywords", word), undefined);
    assert.equal(match("members", "obj." + word + "()")[1], word);
    assert.equal(match("namedArguments", "call(" + word + ": 1)")[1], word);
  }
  const [statement, generator, nested] = generatorBlock.patterns;
  const keyword = new RegExp(statement.begin);
  for (const text of ["yield", "yield i, value", "if ok { yield value }", "save(); yield(x)"]) {
    assert.deepEqual(keyword.exec(text).slice(1), ["yield", undefined]);
  }
  assert.deepEqual(keyword.exec(" yield from xs").slice(1), ["yield", "from"]);
  assert.deepEqual(keyword.exec("yield from_cache()").slice(1), ["yield", undefined]);
  for (const text of ["let x = yield(1)", "obj.yield(2)", "call(yield: 1)", "{yield: 2}", "yielded", "from"]) {
    assert.doesNotMatch(text, keyword);
  }
  for (const scope of [generatorFunction, generatorBlock]) {
    assert.ok(scope.patterns.some(rule => rule.include === "#generatorBlock"));
  }
  assert.equal(generator.include, "#generatorFunction");
  const boundary = new RegExp(nested.begin);
  for (const text of ["fn inner()", "class Child", "|x| {", "|| {", "|x| if x", "; || 3"]) {
    assert.match(text, boundary);
  }
  for (const text of ["fn* inner()", "x == y", "x != y", "x >= 0", "x <= 1"]) assert.doesNotMatch(text, boundary);
  assert.equal(boundary.exec("let x = # continued\n")[1], "=");
  for (const scope of [statement, nested]) {
    assert.deepEqual(scope.patterns.map(rule => rule.include), ["#generatorOperand", "#fieldDelimiters", "$self"]);
    assert.match("; yield y", new RegExp(scope.end));
  }
});

test("a generator operand may continue across comments and line breaks", () => {
  const { generatorBlock, generatorOperand } = grammar.repository;
  const nested = generatorBlock.patterns[2];
  assert.ok(generatorBlock.patterns.some(p => p.include === "#generatorOperand"));
  const continuation = new RegExp(generatorOperand.begin);
  for (const op of ["=", "+=", "**", "<<", "==", ">=", "&&", "||", "in", "not in", ","]) {
    assert.match("value " + op + "\n", continuation);
    const parts = continuation.exec("value " + op + "  # more\n");
    if (op !== ",") assert.equal(parts[1] || parts[2], op);
    assert.equal(parts[3], "# more");
  }
  for (const complete of ["n++", "i--", "data.in", "train", "yield 1"]) {
    assert.doesNotMatch(complete + "\n", continuation);
  }
  const next = new RegExp(generatorOperand.end);
  assert.equal(next.exec("  yield(1)")[1], "yield");
  assert.equal(next.exec("yield + 1")[1], undefined);
  assert.equal(generatorOperand.endCaptures[1].name, "entity.name.function.call.u");
  for (const line of ["  # ignored", "  \n"]) assert.doesNotMatch(line, next);
  const boundary = new RegExp(nested.end);
  for (const line of ["  else {", "except as err {", "finally {", "# pending", ""]) {
    assert.doesNotMatch(line, boundary);
  }
  assert.match("  yield from children", boundary);
});

test("generator headers and nested loops use the same four-space indentation as ordinary blocks", () => {
  const { indentationRules } = require("../language-configuration.json");
  const increase = new RegExp(indentationRules.increaseIndentPattern);
  const decrease = new RegExp(indentationRules.decreaseIndentPattern);
  assert.equal(manifest.contributes.configurationDefaults["[u]"]["editor.tabSize"], 4);
  for (const line of ["fn* rows(", ") -> Iterator<int> {", "    for i in xs { # body", "    } else {"]) {
    assert.match(line, increase);
  }
  for (const line of ["    } else {", "    }", "}"]) assert.match(line, decrease);
  for (const line of ["yield", "    yield i, i * i", "yield from xs", "# yield {"]) {
    assert.doesNotMatch(line, increase);
    assert.doesNotMatch(line, decrease);
  }
});

test("comprehensions, prelude consumers and member calls keep their own scopes", () => {
  for (const input of ["(x for x in xs)", "{x: value for x in xs}", "sum(x for x in xs)"]) {
    assert.equal(match("bindings", input)[2], "x");
  }
  assert.equal(match("bindings", "for k, v in pairs")[3].trim(), "k, v");
  const builtin = grammar.repository.calls.patterns.find(p => p.name === "support.function.builtin.u");
  for (const name of ["iter", "next", "map", "filter", "enumerate", "batched", "zip", "collect",
                      "sorted", "reversed", "sum", "min", "max", "anyOf", "allOf", "any_of", "all_of", "abs"]) {
    assert.match(name + "(xs)", new RegExp(builtin.match));
    assert.doesNotMatch("obj." + name + "(xs)", new RegExp(builtin.match));
    assert.doesNotMatch("Owner::" + name + "(xs)", new RegExp(builtin.match));
  }
  for (const name of ["push", "extend", "indexOf", "reverse", "toKeys", "values", "items",
                      "splitLines", "toTrimmed", "toLowercase", "toUppercase", "toReplaced", "join", "sum",
                      "append", "strip", "get_or_insert", "most_common"]) {
    assert.equal(match("members", "data." + name + "()")[1], name);
  }
});

test("primitive conversions are calls while annotations remain types", () => {
  const builtin = new RegExp(grammar.repository.calls.patterns.find(p => p.name === "support.function.builtin.u").match);
  for (const name of ["int", "float", "bool", "str"]) {
    for (const call of [name + "()", name + " (value)"]) {
      assert.equal(match("types", call), undefined, call);
      assert.equal(builtin.exec(call)?.[0], name);
      assert.doesNotMatch("model." + call, builtin);
      assert.doesNotMatch("my_" + call, builtin);
    }
    for (const type of ["value: " + name, "-> " + name, "Array<" + name + ">"]) {
      assert.equal(match("types", type)?.[0], name);
      assert.doesNotMatch(type, builtin);
    }
  }
  assert.equal(match("types", "value: any")[0], "any");
});

test("parallel assignments target existing names while tuple patterns introduce bindings", () => {
  const { bindings, tupleBindings, tupleMarkers } = grammar.repository;
  const declaration = bindings.patterns.find(rule => rule.captures?.[3]?.patterns);
  const assignment = bindings.patterns.find(rule => rule.captures?.[1]?.patterns);
  const defines = new RegExp(declaration.match);
  const assigns = new RegExp(assignment.match);
  assert.ok(declaration.captures[3].patterns.some(p => p.include === "#tupleBindings"));
  assert.equal(tupleBindings.patterns.at(-1).name, "variable.other.definition.u");
  const targets = assignment.captures[1].patterns;
  assert.equal(targets.at(-1).name, "variable.other.assignment.u");
  for (const rules of [targets, tupleBindings.patterns]) {
    assert.ok(rules.some(p => p.include === "#tupleMarkers"));
  }
  for (const [marker, scope] of [["...", "keyword.operator.u"], ["_", "variable.language.discard.u"]]) {
    assert.equal(tupleMarkers.patterns.find(p => new RegExp(p.match).test(marker))?.name, scope);
  }
  assert.equal(match("tupleMarkers", "_valid_name"), undefined);
  for (const pattern of ["left,right", "(left, right)", "(x,)", "...front, end", "x, (y, ...rest, _), _"]) {
    for (const prefix of ["let", "const"]) {
      const source = prefix + " " + pattern + " = data";
      assert.equal(defines.exec(source)?.[3].trim(), pattern);
      assert.doesNotMatch(source, assigns);
    }
    for (const start of ["", "  ", "foo(); ", "if ok { "]) {
      const source = start + pattern + " = data";
      assert.equal(assigns.exec(source)?.[1].trim(), pattern);
      assert.doesNotMatch(source, defines);
    }
  }
  for (const source of ["a = b, c", "return a, b", "(a,b) == pair", "f(a, b = c)", "let pair = a,b"]) {
    assert.doesNotMatch(source, assigns);
    assert.doesNotMatch(source, defines);
  }
  assert.equal(defines.exec("with mgr as first, ...tail { work() }")[3].trim(), "first, ...tail");
});

test("formatted strings distinguish literal braces and recursively embed U fields", () => {
  const { strings, interpolation, fieldDelimiters, formattedText } = grammar.repository;
  const formatted = strings.patterns[0];
  const prefix = new RegExp(formatted.begin);
  assert.equal(prefix.exec('print(f"hello")')[1], "f");
  assert.doesNotMatch('namef"hello"', prefix);
  assert.doesNotMatch('"ordinary"', prefix);
  const escape = formattedText.patterns.find(p => p.name === "constant.character.escape.brace.u");
  assert.deepEqual("{{literal}}".match(new RegExp(escape.match, "g")), ["{{", "}}"]);
  assert.ok(formattedText.patterns.findIndex(p => p.include === "#interpolation") > formattedText.patterns.indexOf(escape));
  const opening = new RegExp("^" + interpolation.begin);
  assert.doesNotMatch("{{", opening);
  assert.match("{n=}", opening);
  assert.match("{{{n}}}".slice(2), opening);
  assert.equal(interpolation.contentName, "meta.embedded.expression.u");
  // $self allows ordinary and formatted double quotes inside a field.
  assert.ok(interpolation.patterns.some(p => p.include === "$self"));
  for (const [open, close] of [["{", "}"], ["[", "]"]]) {
    const region = fieldDelimiters.patterns.find(p => p.begin && new RegExp(p.begin).test(open));
    assert.match(close, new RegExp(region.end));
    assert.deepEqual(region.patterns.map(p => p.include), ["#fieldDelimiters", "$self"]);
  }
});

test("debug and formatting markers exclude comparisons and nested punctuation", () => {
  const { interpolation } = grammar.repository;
  const regex = name => new RegExp(interpolation.patterns.find(p => p.name === name).match);
  const debug = regex("keyword.operator.debug.u");
  for (const field of ["{n=}", "{loss=:.4f}", "{n = }"]) assert.match(field, debug);
  for (const field of ["{x == y}", "{x != y}", "{x <= y}", "{x >= y}"]) assert.doesNotMatch(field, debug);
  const spec = regex("constant.other.format-specifier.u");
  assert.equal(spec.exec("{loss:.4f}")[0], ":.4f");
  assert.doesNotMatch("{loss:.4f\n}", spec);
  for (const fill of ["'", '"']) assert.equal(spec.exec("{n:" + fill + ">4}")[0], ":" + fill + ">4");
  assert.ok(interpolation.patterns.some(p => p.include === "#fieldDelimiters"));
});

test("membership keeps not contextual and recognizes the two-word operator", () => {
  assert.equal(match("keywords", "needle in container")[0], "in");
  assert.equal(match("keywords", "needle not in container")[0], "not in");
  assert.equal(match("keywords", "x not\tin data")[0], "not\tin");
  assert.equal(match("keywords", "not(x)"), undefined);
  assert.equal(match("keywords", "not inside"), undefined);
  assert.equal(match("bindings", "for not in labels")[2], "not");
  assert.equal(match("members", "x.not()")[1], "not");
  assert.equal(match("namedArguments", "f(not: 1)")[1], "not");
});

test("syntax and editor word selection agree on single digit separators", () => {
  const number = grammar.repository.constants.patterns.find(p => p.name === "constant.numeric.u");
  const whole = new RegExp("^(?:" + number.match + ")$");
  const words = new RegExp(require("../language-configuration.json").wordPattern);
  for (const text of ["1_000", "1_2.3_4e+0_3", "4_0.0_5", "1e-1_0", "0.25", "35"]) {
    assert.match(text, whole);
    assert.equal(words.exec(text)[0], text);
  }
  for (const text of ["_1", "1_", "1__0", "1_.2", "1._2", "1e_3", "1e+_3", "1_0e3_"]) {
    assert.doesNotMatch(text, whole);
  }
});

test("floor division and bitwise operators keep compound assignments intact", () => {
  const operators = grammar.repository.operators.patterns[0].match;
  const tokens = text => text.match(new RegExp(operators, "g"));
  for (const op of ["//", "&", "|", "^", "<<", ">>"]) {
    assert.deepEqual(tokens("left " + op + " right"), [op]);
    assert.deepEqual(tokens("result " + op + "= right"), [op + "="]);
  }
  assert.deepEqual(tokens("flags |= ~mask & 1 << 3"), ["|=", "~", "&", "<<"]);
  assert.deepEqual(tokens("fn ref(x: &int) -> &int: &value"), ["&", "->", "&", "&"]);
  assert.deepEqual(tokens("|n: int| n // 4 ** 2"), ["|", "|", "//", "**"]);
  assert.deepEqual(tokens("|| left && right || other"), ["||", "&&", "||"]);
  assert.equal(match("comments", "n // 3 # groups")[0], "# groups");
  assert.equal(match("parameters", "fn f(x: int, /, **kwargs: int)")[1], "**");
  assert.equal(match("parameters", "n // m"), undefined);
});

test("nested type closers take priority over shifts in annotations", () => {
  const order = grammar.patterns.map(rule => rule.include);
  assert.ok(order.indexOf("#typeParameters") < order.indexOf("#operators"));
  const nested = grammar.repository.typeParameters.patterns.find(p => p.begin);
  const opens = new RegExp(nested.begin);
  for (const text of ["Array<Dict<str, int>>=[]", "Dict<str, int>>=", "Option<int>=None", "dict<str, [int]>"]) {
    assert.match(text, opens);
  }
  for (const text of ["value << 2", "x<<T>>n", "left <= right", "n < m > k"]) {
    assert.doesNotMatch(text, opens);
  }
  assert.equal(new RegExp(nested.end).exec(">>=")[0], ">");
  assert.ok(nested.patterns.some(rule => rule.include === "#typeParameters"));
  assert.equal(match("typeParameters", "fn map<Input, Output>")[1], "Input, Output");
});

const stringPrefixes = ["", "f", "F", "r", "R", "rf", "rF", "Rf", "RF", "fr", "fR", "Fr", "FR"];

test("literal prefixes and exact closing delimiters cover both quote styles", () => {
  const rules = grammar.repository.strings.patterns;
  for (const prefix of stringPrefixes) {
    const raw = /r/i.test(prefix);
    const formatted = /f/i.test(prefix);
    for (const quote of ["'", '"', "'''", '"""']) {
      const text = prefix + quote + "line\n# still text" + quote;
      const opening = rules.find(rule => new RegExp(rule.begin).exec(text)?.index === 0);
      assert.ok(opening, text);
      const captures = new RegExp(opening.begin).exec(text);
      assert.equal(captures[0], prefix + quote);
      if (prefix) assert.equal(captures[1], prefix);
      // TextMate substitutes this backreference from the opening match.
      assert.match(opening.end, /^\\[12]$/);
      assert.equal(captures[Number(opening.end.slice(1))], quote);
      const style = quote.startsWith("'") ? "single" : "double";
      assert.equal(opening.name, "string.quoted." + style + (raw ? ".raw" : "") +
        (formatted ? ".interpolated" : "") + ".u");
      const includes = opening.patterns.map(p => p.include);
      assert.equal(includes.includes("#rawDelimiters"), raw);
      assert.equal(includes.includes("#escapes"), !raw);
      assert.equal(includes.includes("#formattedText"), formatted);
    }
  }
  for (const rule of rules.filter(r => r.beginCaptures[1].name === "storage.type.string.u")) {
    for (const text of ["namef'x'", 'valueRF"x"', "rR'x'", "ff'x'", 'b"x"', "u'x'"]) {
      assert.doesNotMatch(text, new RegExp(rule.begin));
    }
  }
});

test("raw backslashes protect delimiters by parity without hiding braces or decoding escapes", () => {
  const { rawDelimiters, escapes } = grammar.repository;
  const guarded = new RegExp(rawDelimiters.match, "g");
  for (const quote of ["'", '"']) {
    for (let count = 0; count <= 6; ++count) {
      const text = "\\".repeat(count) + quote.repeat(3);
      assert.equal(text.replace(guarded, ""), quote.repeat(3 - count % 2));
    }
  }
  for (const text of ["\\n", "\\t", "\\{x}", "\\{{", "\\}}", "\\x41", "\\u1234"]) {
    assert.equal(text.replace(guarded, ""), text);
  }
  const scope = text => escapes.patterns.find(rule => new RegExp(rule.match).test(text))?.name;
  for (const c of ["n", "r", "t", "0", "'", '"', "\\"]) {
    assert.equal(scope("\\" + c), "constant.character.escape.u");
  }
  for (const c of ["x", "u", "a", "{", "", "\n"]) {
    assert.equal(scope("\\" + c), "invalid.illegal.escape.u");
  }
});

test("quote pairs leave comments and existing string contents alone", () => {
  const config = require("../language-configuration.json");
  assert.deepEqual(config.comments, { lineComment: "#" });
  for (const quote of ["'", '"']) {
    for (const prefix of [...stringPrefixes, quote.repeat(2)]) {
      const item = config.autoClosingPairs.find(pair => pair.open === prefix + quote);
      assert.equal(item?.close, prefix === quote.repeat(2) ? quote.repeat(3) : quote);
      assert.deepEqual(item.notIn, ["string", "comment"]);
    }
    for (const delimiter of [quote, quote.repeat(3)]) {
      assert.ok(config.surroundingPairs.some(pair => pair.open === delimiter && pair.close === delimiter));
    }
  }
});
