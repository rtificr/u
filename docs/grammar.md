# U grammar

U programs use UTF-8 `.u` source files. A `.ui` file describes a module's static interface. For type checking, dispatch, copying and gradual boundaries, see the [type system](type-system.md). The grammar below describes accepted programs. The parser can also retain incomplete syntax so that editors can report multiple errors.

Save any `u` example on this page as `main.u`. Run `ulang check main.u` and then `ulang run main.u`. The grouped context example uses Python's standard library. The other examples use the automatically loaded core.

```u
fn square(n: int) -> int: n ** 2

let squares: [int] = []
for n in range(1, 5) {
    squares.push(square(n))
}

assert(squares == [1, 4, 9, 16])
print(squares)
```

## Lexical rules

| Element | Rule |
| --- | --- |
| Identifier | ASCII letter or underscore, then zero or more ASCII letters, digits or underscores. Names are case-sensitive. |
| Comment | `#` through the end of the line, outside a string. |
| Horizontal space | Spaces, tabs, carriage returns and form feeds separate tokens. Indentation has no syntactic significance. |
| Statement separator | A line feed, including the one in CRLF, or `;`. Repeated separators are allowed. |
| Integer | One or more decimal digits. A single underscore may separate adjacent digits in integers, fractions and exponents, as in `100_000` and `1.0_5e-0_3`. Values must fit a signed 64-bit integer. A prefix minus allows the exact minimum `-9223372036854775808`. |
| Float | Decimal digits followed by a dot and at least one digit, an exponent, or both. An exponent starts with `e` or `E`, an optional sign and at least one digit. Examples include `1.0`, `1e3` and `2.5e-2`. A literal must produce a finite 64-bit float. |
| String | Surround UTF-8 text with matching single or double quotes. Three matching quotes on each side allow the same quote inside the text. All forms preserve physical line breaks and indentation. The escapes are `\n`, `\r`, `\t`, `\0`, `\'`, `\"` and `\\`. Other escapes are errors. |
| Raw string | An adjacent `r` prefix keeps backslashes in the text. An odd number of backslashes before a quote protects it from closing the string. A raw string cannot end in an odd number of backslashes. |
| Formatted string | An adjacent `f` prefix enables interpolation, as in `f"step={step:03}"`. Double a brace to include it literally. Combine with the raw prefix as `rf` or `fr`. Prefixes are case-insensitive. |
| Boolean | `true` and `false`. |

Reserved words are `as`, `break`, `class`, `const`, `continue`, `else`, `enum`, `except`, `extern`, `false`, `finally`, `fn`, `for`, `if`, `impl`, `in`, `interface`, `let`, `match`, `mod`, `module`, `pub`, `raise`, `return`, `true`, `try`, `use`, `while` and `with`. A member name after a dot or a named argument label can be a reserved word. For example, `model.class` and `call(with: value)` are valid.

`yield` and `from` are contextual. A statement beginning with `yield` has special meaning in a [generator function](#generator-functions). Elsewhere, `yield` remains an ordinary name, including inside a nested ordinary function or lambda. `from` introduces delegation immediately after `yield`. Write `yield (from)` to emit the value of a variable named `from`.

A separator ends a statement. A closing block brace or the end of the file can finish the last statement. A newline can precede `else`, `except` or `finally`. A semicolon ends the preceding construct. Delimited lists permit newlines around commas and inside their delimiters, including after a trailing comma. A bare tuple or pattern can continue on a new line after a comma.

Break a long expression after an operator or assignment, or start the next line with a member dot. An otherwise complete expression ends at a newline, so a following `-`, `(` or `[` starts a separate statement. Braces enclose statements in a body position and dictionary entries in an expression position. Use parentheses to return a dictionary from a lambda whose body would otherwise begin with `{`.

## Reading the grammar

Quoted text denotes tokens. Unquoted names refer to productions. Brackets mark an optional part and braces mark repetition. `list(X)` means zero or more comma-separated occurrences of X and `nonempty(X)` requires at least one. Both list forms allow a final comma. `sep` means one or more statement separators. Layout permitted around list elements is implicit.

```ebnf
program       = statements
statements    = [sep] [statement {sep statement} [sep]]
statement     = declaration | "return" [stmtValue] | expression
              | unpackPattern "=" stmtValue | expression "=" bareTuple | yieldStmt
yieldStmt     = "yield" [stmtValue | "from" stmtValue]
stmtValue     = expression | bareTuple
bareTuple     = expression "," expression {"," expression}
path          = identifier {"." identifier}
generics      = "<" nonempty(identifier) ">"
typeArgs      = "<" nonempty(type) ">"
parameter     = identifier ":" type
parameters    = "(" list(parameter) ")"
formal        = parameter ["=" expression] | "/" | "*" | "*" parameter | "**" parameter
formals       = "(" list(formal) ")"
signature     = "fn" identifier [generics] formals ["->" type]
function      = signature body
              | "fn" "*" identifier [generics] formals "->" iteratorType block
iteratorType  = "Iterator" "<" type ">"
body          = ":" expression | block
block         = "{" statements "}"
```

`return` is a statement inside a function, method or lambda. Use a block for an explicit return. A bare `return` immediately before a separator, closing brace or end of file returns unit. An omitted function result type is `()`.

## Types

```ebnf
type          = path [typeArgs] | "&" type | "[" type "]"
              | "()" | "(" type "," list(type) ")"
              | "fn" "(" list(type) ")" ["->" type]
```

`[T]` and `Array<T>` denote arrays. `dict<K,V>` and `Dict<K,V>` denote dictionaries. A tuple with one element requires the comma in `(T,)`. Function types contain parameter types alone, while function declarations and lambda parameters include names. A function type without an arrow returns unit. Nested types use the same grammar in source and interface files. In an annotation such as `Option<int>=None` the closing angle and assignment are separate tokens.

```u
fn apply<Input, Output>(f: fn(Input) -> Output, x: Input) -> Output: f(x)
let head: fn((int, str)) -> int = |p: (int, str)| p[0]
let n: int = apply(head, (7, "days"))
let single: (int,) = (n,)
assert(single[0] == 7)
```

## Declarations

```ebnf
declaration   = {decorator} ["pub" {decorator}] exportable
              | useDecl | externDecl | implementation | unpack
exportable    = binding | function | classDecl | enumDecl
              | interfaceDecl | moduleDecl
binding       = ("let" | "const") identifier [":" type] "=" stmtValue
part          = ["..."] identifier | tuplePattern
tuplePattern  = "(" part "," list(part) ")"
unpackPattern = tuplePattern | part "," part {"," part}
pattern       = identifier | unpackPattern
unpack        = ("let" | "const") unpackPattern "=" stmtValue
decorator     = "@" path ["(" list(expression) ")"] [sep]
classDecl     = "class" identifier [generics] [":" identifier]
                "{" {classMember [sep]} "}"
classMember   = binding | function
interfaceDecl = "interface" identifier [generics] "{" {apiSignature [sep]} "}"
implementation = "impl" identifier [typeArgs] "for" identifier [typeArgs]
                 "{" {function [sep]} "}"
               | "impl" "fn" formals ["->" type] "for" identifier
                 [typeArgs] body
               | "impl" "fn" "*" formals "->" iteratorType "for" identifier
                 [typeArgs] block
enumDecl      = "enum" identifier [generics] [":" type]
                "{" {enumMember [sep]} "}"
enumMember    = variant [","] | function
variant       = [discriminator ":"] identifier
                ["(" list(type) ")" | "{" {field [","] [sep]} "}"]
field         = identifier ":" type
discriminator = ["-"] (integer | float) | string | boolean
```

`pub` is valid once at module scope. Decorators can target bindings, functions, classes and enums. A factory call with no arguments still uses parentheses, as in `@configure()`. A decorator on a method, field, import, module declaration, interface, implementation or foreign block is an error. The bundled library has a reserved `@lang("…")` form for linking an exact signature or class to the runtime. A linked function has no source body.

A bare tuple packs at least two expressions, with no trailing comma. It can follow `return`, `yield`, `yield from` or the `=` in a binding or assignment statement. An ordinary assignment still requires a writable place on the left. Use `(item,)` for a single value. Parenthesize the tuple inside another expression, after a compound operator such as `+=`, or to include an assignment as an element. For example, `emit(x, y)` passes two arguments and `emit((x, y))` passes one tuple.

An unpacking declaration binds a tuple pattern, optionally nested. The outer parentheses can be omitted for two or more parts. Write `(item,)` for a one-element tuple. An underscore inside a tuple discards that position, while `let _ = 1` declares an ordinary variable. Unpacking declarations have no decorator, export or explicit type annotation. The same pattern grammar is available in loops, comprehensions and context managers.

Each tuple level can contain one rest binding, written as three adjacent dots followed by a name. The rest collects all items between the fixed positions into an array. A leading or trailing rest works the same way. Use `..._` to discard those items and `(...items,)` to collect the entire input. A rest binding requires a tuple pattern. Names other than `_` must be unique across the entire pattern.

Omit `let` to assign to existing mutable names. U evaluates the right side once, checks the entire pattern and all targets, then writes the new values. A failed match leaves the targets untouched by the assignment. Effects from evaluating the input or advancing an iterator still happen. Tuple reassignment is a statement. Its pattern accepts only names, nested tuples and rest bindings, so member and index writes require separate assignments.

```u
fn pairOf(left: int, right: int) -> (int, int) {
    return left, right
}

let left, right = pairOf(1, 2)
let original = left, right
left, right = right, left
assert((left, right) == (2, 1))

(left, right) = original
assert((left, right) == (1, 2))
```

```u
let shape = [32, 28, 28, 3]
let batch, ...spatial, channels = shape
assert(batch == 32 && channels == 3)
assert(spatial == [28, 28])

let rows = [[10, 7, 8], [11], [12, 9]]
let features = [values for id, ...values in rows]
assert(features == [[7, 8], [], [9]])
```

```u
let (label, (width, _)) = ("image", (28, 28))
const a, b = [3, 4]
let entries = {"width": width, "area": a * b}
let total = 0
for _, size in entries { total += size }
assert(label == "image" && total == 40)
```

Class and implementation bodies allow compact adjacent member declarations introduced by keywords. Separate ordinary statements inside a method body. A class can name one superclass. Methods use implicit `self` and, when there is a parent, `super`. Interface members have signatures only. An implementation of a function type supplies the callable behavior of an instance.

An enum with a declared discriminator type requires a literal before **each** variant. Its methods use ordinary function signatures. Tuple payloads have positional constructors. Field payloads require named arguments. The order of fields in the declaration determines the order of pattern bindings.

```u
enum Reply: str {
    "ok": Value { code: int, message: str }
    "empty": Empty
}

let reply = Reply::Value(message: "ready", code: 200)
let status = match reply {
    Reply::Value(code, _): code
    Reply::Empty: 204
}
assert(status == 200)
assert(reply.discriminator == "ok")
```

## Generator functions

Write `fn*` with a brace body and an explicit `Iterator<T>` result. A call binds arguments and defaults, then returns a cursor. The first pull starts the body. Each `yield` produces one item and pauses the function until the next pull. A bare `yield` produces `()`. A bare `return` or reaching the end closes the cursor. A generator cannot return a value.

Use `yield x, y` for one pair. Use `yield from source` to forward the items of an iterable in order. In this example the pairs stay within sentence boundaries, even when the input includes an empty sentence.

```u
fn* neighbors(ids: [int]) -> Iterator<(int, int)> {
    for i in range(1, len(ids)) {
        yield ids[i - 1], ids[i]
    }
}

fn* samples(sentences: [[int]]) -> Iterator<(int, int)> {
    for sentence in sentences {
        yield from neighbors(sentence)
    }
}

let pairs = samples([[4, 7, 9], [], [2, 6]])
assert(pairs.next() == Some((4, 7)))
assert(collect(pairs) == [(7, 9), (2, 6)])
```

Place `yield` directly in the function body or in the brace bodies of `if`, `else`, `while`, `for` and `match` statements. Operands, conditions, initializers, comprehensions and lambdas cannot suspend. A `try`, `except`, `finally` or `with` region must finish before the generator yields. To stream data from an open file, keep the consuming loop in the caller's `with` block.

Nested functions, class methods, enum methods and implementations can all use `fn*`. The callable type stays `fn(...) -> Iterator<T>`. Interfaces and `.ui` files describe that type with a plain `fn` signature.

## Expressions and calls

The table defines precedence in descending order. `@` begins a decorator at a declaration and means matrix multiplication between expressions. A pair of stars in prefix position means two dereferences. An infix pair means exponentiation.

Power binds before a preceding minus. On the right of a power, a minus can start the exponent. For example, `2.0 ** -2 ** 2` means `2.0 ** -(2 ** 2)`, which gives `0.0625`. A negative exponent requires at least one floating-point operand for native numbers.

Use parentheses when the minimum integer is the base of a power or the receiver of a method. Both `(-9223372036854775808) ** 0` and `(-9223372036854775808).pow(0)` give `1`. Without the parentheses, the operation would first need the positive integer `9223372036854775808`, which exceeds the signed 64-bit range. The minimum can stand alone or appear directly as an exponent in `2.0 ** -9223372036854775808`.

| Operators | Order and meaning |
| --- | --- |
| Call `(…)`, subscript `[…]`, member `.name`, qualified name `::name`, `++`, `--` | Postfix, left to right. An update returns the old value. |
| Prefix `*` | Dereference. |
| `**` | Right-associative power. `2 ** 3 ** 2` means `2 ** (3 ** 2)`. |
| Prefix `-`, `!`, `~`, `&` | Negation, logical negation, bitwise inversion, writable reference. `-2 ** 2` means `-(2 ** 2)`. |
| `*`, `/`, `//`, `%`, `@` | Left to right. Use `//` for floor division. |
| `+`, `-` | Left to right. |
| `<<`, `>>` | Signed shifts, left to right. Both angle tokens must touch. |
| `&` | Bitwise intersection. |
| `^` | Bitwise exclusive or. |
| `\|` | Bitwise union. |
| `<`, `<=`, `>`, `>=`, `==`, `!=`, `in`, `not in` | Adjacent comparisons form a chain. Membership produces a boolean. |
| `&&` | Left to right. Built-in booleans short-circuit. |
| `\|\|` | Left to right. Built-in booleans short-circuit. |
| `=`, `+=`, `-=`, `*=`, `/=`, `%=`, `**=`, `@=`, `//=`, `<<=`, `>>=`, `&=`, `^=`, `\|=` | Right-associative assignment to a writable place. |

```ebnf
expression    = prefix {postfix | infix expression}
prefix        = integer | float | string | formatted | boolean | identifier
              | "(" expression ")" | "()" | "(" expression "," list(expression) ")"
              | "[" list(expression) "]" | "{" list(entry) "}"
              | ("-" | "!" | "~" | "&" | "*" | "**") expression
              | lambda | conditional | whileExpr | forExpr | matchExpr
              | "break" | "continue" | withExpr | tryExpr | "raise" [expression]
              | "[" expression clauses "]" | "{" entry clauses "}"
              | "(" expression clauses ")"
formatted     = 'f"' {text | "{{" | "}}" | field} '"'
field         = "{" expression ["="] [":" formatSpec] "}"
clauses       = clause {clause}
clause        = "for" pattern "in" expression {"if" expression}
entry         = expression ":" expression
postfix       = "(" list(argument) ")" | "(" expression clauses ")"
              | "[" nonempty(subscript) "]" | ("." | "::") label | "++" | "--"
label         = identifier | reservedWord
argument      = [label ":" | "..." [":"]] expression
subscript     = expression | "..." | [expression] ":" [expression] [":" [expression]]
infix         = "**" | "*" | "/" | "//" | "%" | "@" | "+" | "-"
              | "<<" | ">>" | "&" | "^" | "|"
              | comparison | "&&" | "||"
              | "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "**=" | "@="
              | "//=" | "<<=" | ">>=" | "&=" | "^=" | "|="
comparison    = "<" | "<=" | ">" | ">=" | "==" | "!=" | "in" | "not" "in"
lambdaParam   = identifier [":" type]
lambda        = ("||" | "|" list(lambdaParam) "|") (expression | block)
conditional   = "if" expression body ["else" (body | conditional)]
whileExpr     = "while" expression body
forExpr       = "for" pattern "in" expression body
withExpr      = "with" expression ["as" pattern] body
              | "with" "(" nonempty(manager) ")" body
manager       = expression ["as" (identifier | tuplePattern)]
tryExpr       = "try" body (handler {handler} ["finally" body] | "finally" body)
handler       = "except" [expression] ["as" identifier] body
matchExpr     = "match" expression "{" arm {[sep] arm} "}"
arm           = (path ["::" identifier] ["(" list(identifier) ")"] | "_") body
```

A lambda can omit any parameter annotation. The checker uses the expected callback type when it can determine one. Otherwise an omitted type falls back to `any`. Write `|x: any|` to keep a parameter explicitly dynamic. Lambda parameters have fixed arity and accept neither defaults nor the `/`, `*` or `**` markers. Function, method, interface, intrinsic and C declarations still require parameter types.

At the start of an expression, `|x|` introduces a lambda and `||` introduces one with no parameters. After a value, `|` and `||` mean bitwise and logical OR respectively. Thus `|x|x|1` formats as `|x| x | 1`. Separate adjacent delimiters in nested lambdas, as in `|x| |y| x + y`.

```u
let twice: fn(int) -> int = |x| x * 2
let combine: fn(int, int) -> int = |bits, mask: int| { bits | mask }
let answer = || 42
assert(twice(3) == 6)
assert(combine(4, 1) == 5)
assert(answer() == 42)
```

U 0.2 gives all comparisons the same precedence. In `a < b == c`, U compares `a` with `b`, then compares `b` with `c` if the first result is true. Parentheses split a chain. Write `(a < b) == c` to compare the first result with `c`, as in earlier versions.

U evaluates each operand at most once, from left to right. A false intermediate result becomes the value of the chain and skips the remaining operands. Otherwise the last comparison supplies the value. Each intermediate result must be a boolean or support a host truth test. A Python array with ambiguous truth can fail that test even when a single comparison would return an array.

```u
let i = 2
assert(0 < i++ <= 2)
assert(i == 3)
assert(!(5 < 1 < i++))
assert(i == 3)
assert(1 < i in [2, 3])
assert((1 < 2) == true)
```

Use `in` and `not in` to test for an element, a dictionary key or a substring. A stream advances only through the first match, or to its end if no element matches. The spelling `not` is an ordinary identifier outside this operator. A Python container controls its own membership tests.

```u
let widths = {"small": 128, "large": 1_024}
assert("large" in widths && 1_024 in widths.values())
assert("rain" in "training" && "GPU" not in "CPU")
let batches = range(50_000)
assert(2 in batches)
assert(batches.next() == Some(3))
```

A formatted string uses the same escapes as an ordinary string unless it is raw. Raw mode applies to literal text. Each embedded expression uses the ordinary U grammar. The expression in a field may contain quoted strings, calls with labels, dictionary entries, subscripts or another formatted string. A single colon outside nested delimiters starts the format specification. The two adjacent colons in `str::len` belong to the expression. Parenthesize an expression that uses a colon at that level. An equals sign immediately before the closing brace or format specification also prints the original expression text. Formatting runs once per field, from left to right. See [formatted output](formatting.md) for supported specifications and Python objects.

```u
let loss = {"train": 0.125}
let step = 7
assert(f"{{{step:03}}} {loss["train"]:.2%}" == "{007} 12.50%")
assert(f"{step = }" == "step = 7")
```

### Method calls and qualified functions

Use a dot for a method on a value. A leading dot on the next line continues the expression. If there is no such member, U looks up a visible function and passes the value as its first argument. This is why `n.clampLow(0)` below calls `clampLow(n, 0)`.

```u
fn clampLow(value: int, minimum: int) -> int: max(value, minimum)

let readings = [-2, 1, 3]
let adjusted = readings
    .iter()
    .map(|n| n.clampLow(0))
    .collect()

assert(adjusted == [0, 1, 3])
assert(adjusted.getOption(1).map(|n| n * 2).unwrapOr(0) == 2)
```

An existing field or method wins, even if a function with the same name is in scope. Python objects use Python attribute lookup. For the prelude's callback-first `map` and `filter`, the receiver supplies the first input sequence. For example, `xs.map(f, ys)` calls `map(f, xs, ys)`. U always evaluates the receiver once, before the arguments.

Run `ulang doc --std Iterator` to see the [chained signatures](documentation.md#look-up-an-item) alongside the methods declared by the interface.

Use `Type::method` for the unbound function. This form of [uniform function call syntax](type-system.md#classes-interfaces-and-operators) (UFCS) also works with interfaces and enum functions. A constructor such as `Option::Some(1)` needs no existing value.

```u
let rows = [" 1 ", "25", "300 "]
let lengths = rows.iter().map(str::toTrimmed).map(str::len).collect()
assert(lengths == [1, 2, 3])
assert(Array::len(rows) == rows.len())
```

In a subscript, `values[start::step]` is a slice. Parenthesize a qualified index to distinguish it from a slice, as in `values[(Table::index(row))]`.

### Arguments

U evaluates arguments in source order. Supply positional values and `...items` before keyword values and `...: options`. The former expands an iterable, the latter a string-keyed dictionary or Python mapping. No label may receive two values. The three dots must be adjacent. Ordinary prefix `*` and `**` retain their reference semantics. Call sites infer type arguments.

```u
fn cost(base: int, /, *values: int, scale: int = 1, **extras: int) -> int {
    base + scale * sum(values) + sum(extras.values())
}
let numbers = [2, 3]
let config = {"scale": 4, "bias": 1}
assert(cost(5, ...numbers, ...: config) == 26)
```

Use square brackets to collect an array, braces to collect a dictionary and parentheses to produce a lazy iterator. A generator used as the only positional argument can borrow the call's parentheses. Put the generator in its own parentheses when other arguments are present.

```u
let scores = [("owl", 8), ("fox", 3), ("bee", 7)]
let selected = {name: n for name, n in scores if n >= 7}
let labels = [name for name, _ in selected]
let stream = (n * 2 for _, n in scores)
assert(labels == ["owl", "bee"])
assert(stream.next() == Some(16))
assert(sum(stream) == 20)
assert(sum(n for _, n in scores) == 18)
```

`break` exits the nearest loop and `continue` skips to its next iteration. Both need a loop body in the same invocation. A comprehension has its own loop scope. A `with` expression manages a foreign context and can bind the entry value. See [control flow and cleanup](runtime.md#control-flow-and-cleanup) for propagation rules.

Wrap multiple managers in one pair of parentheses. U evaluates and enters each manager from left to right. Each binding is available to the managers that follow it and to the body. Entered managers exit in reverse order, including when a later entry fails or the body returns early. This is equivalent to nested `with` blocks.

```u
use contextlib
use io

with (
    io.StringIO("train 48") as source,
    contextlib.nullcontext(source.read().split()) as (split, count),
) {
    assert(split == "train" && int(count) == 48)
}
```

Inside a group, a comma separates managers. Use `as (x, y)` to unpack the value from one manager. Outside a group, `with manager as x, y { ... }` still unpacks one entry value. In `with (factory)(args) { ... }` the call produces the single manager.

An `except` clause can match a Python exception class or a tuple of classes. A clause without a selector catches any runtime failure and must come last. Use `raise` inside a handler to propagate the original failure or `raise value` to signal a string or Python exception. A `try` needs a handler or `finally`. Separate clauses by whitespace or newlines.

```u
fn divide(n: int, d: int) -> int {
    try {
        if d == 0: raise "empty batch"
        n / d
    } except as reason {
        assert(reason == "empty batch")
        0
    }
}
assert(divide(8, 2) == 4)
assert(divide(8, 0) == 0)
```

A comma in a subscript makes one tuple key, including `x[0,]`. `x[0, 1]` is equivalent to `x[(0, 1)]`. A slice retains omitted bounds. Native arrays, strings and tuples accept a single index or slice. A plain array slice assignment such as `samples[::2] = values` consumes an iterable. See [slice writes](runtime.md#collections-and-iteration) for size and reference rules. For a host tensor, `x[..., -1]` passes the host ellipsis singleton and `x[:, (), :]` includes Python's `None` to insert an axis. The host determines multidimensional indexing and slice assignment behavior.

Use parentheses to choose the target of an update. `(*p)++` increments the referenced value. `*p++` tries to update `p` before dereferencing the result.

```u
let values = [10, 20, 30, 40]
let p: &int = &values[1]
let old = (*p)++
assert(old == 20)
assert(values[1:4:2] == [21, 40])
assert(values[::-1] == [40, 30, 21, 10])
assert(-2 ** 2 == -4)
```

A match arm starts with a variant name, a qualified path or a final `_` catch-all. Use the same path to construct and match a variant, such as `Reply::Value` or `api.Reply::Value`. The older `Reply.Value` spelling also works. Payload names are positional. Inside a pattern, `_` skips one payload without binding a variable. The catch-all has no payload. A match needs at least one arm.

## Modules, native declarations and interface files

```ebnf
useDecl       = "use" useTree
useTree       = path ["as" identifier | "." "*" | "." "{" list(useTree) "}"]
moduleDecl    = "mod" (path | "{" nonempty(path) "}")
externDecl    = "extern" "c" string "{" {foreignFn [sep]} "}"
foreignFn     = "fn" identifier parameters "->" type ["as" string]
interfaceFile = [sep] "module" path {sep interfaceItem} [sep]
interfaceItem = apiSignature | valueSignature | classSignature
apiSignature  = "fn" identifier [generics] "(" list(apiParameter) ")" ["->" type]
apiParameter  = parameter ["=" "..."] | "/" | "*" | "*" parameter | "**" parameter
valueSignature = ("let" | "const") identifier ":" type
classSignature = "class" identifier [generics]
                 "{" [sep] [apiMember {sep apiMember} [sep]] "}"
apiMember     = valueSignature | apiSignature
```

`mod` requires a U source module. `use` supports module aliases, individual exported names, nested groups and wildcards. Examples include `use data as d`, `use data.{read, write as save}` and `use data.*`. Only `pub mod` re-exports a child as a module declaration. An ordinary `use` introduces a local binding.

A C declaration retains the parameter names and optional symbol alias. The [numeric C ABI](native.md) allows zero through four parameters. Each parameter and the result can independently be `int` or `float`. Calls are positional and require exact numeric types. Checking the spelling cannot establish that the library exports a matching binary signature. The reviewed math functions are available by default. Other bindings require explicit native trust.

A `.ui` file starts with its dotted module path. Members have no initializers or bodies. Function and method declarations in an interface file can describe host calling conventions.

| Marker | Meaning |
| --- | --- |
| `/` | Parameters before this marker are positional only. It follows at least one parameter and can occur once, before `*`. |
| `*` | Starts the keyword-only parameters. A bare star requires at least one named keyword-only parameter. |
| `*values: T` | Accepts zero or more additional positional arguments of type `T`. Following ordinary parameters are keyword only. |
| `**options: T` | Accepts zero or more extra keywords whose values have type `T`. This parameter must be last. |
| `= ...` | An interface declares that a default is available. The three dots are literal and adjacent. The signature neither specifies nor evaluates the default. |

A required positional parameter cannot follow an optional positional parameter. Required and optional keyword-only parameters can be mixed. A parameter between `/` and `*` accepts either a positional value or its label. A signature allows one bare `*` or one variadic positional parameter. It can also have one variadic keyword parameter. Neither variadic parameter can have a default. All parameter names must be distinct.

U functions, methods and `impl fn` follow the same parameter ordering rules. Their defaults are expressions, evaluated at each call that omits the corresponding value. Inside the function, `*values: T` binds an array `[T]` and `**options: T` binds a `Dict<str, T>`. A positional-only name is available as a separate key in `**options`. An `interface` block and a `.ui` file use `= ...` for optional parameters. Lambdas and C declarations both use fixed parameter lists. Only lambdas permit omitted parameter types.

Save the following as `adapter.ui` and check it with `ulang check adapter.ui`.

```ui
module adapter

class Batch<Item> {
    const size: int
    fn first(*, fallback: Item = ...) -> Item
    fn extend(*items: Item, copy: bool = ...) -> Batch<Item>
}

fn fromValues<Item>(values: [Item], /, *, copy: bool = ...) -> Batch<Item>
fn transform(x: int, /, offset: int = ..., *, scale: float = ..., label: str) -> float
fn aggregate(*values: float, title: str, **weights: float) -> float
```

## Diagnostics and limits

The parser reports half-open UTF-8 byte spans. The signed minimum, overflowing magnitudes, invalid escapes and invalid tokens are handled without host integer parsing panics. Recursive syntax, postfix chains, comparison chains and left-associated expressions share a budget of 48 active parser levels. A single construct may use more than one level. Split a long expression into named intermediate results if it reaches the limit.

The editor parser can preserve valid siblings after invalid tokens or statements, including inside a function block. It collects up to 64 syntax errors. Checking and running a complete file still require valid source.
