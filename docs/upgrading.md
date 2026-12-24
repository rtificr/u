# Moving a U project to 0.2

Rebuild the CLI and language server together with a matching CPython development library. The [build guide](../README.md#build-and-run) covers the Python-enabled and standalone configurations. For a Python host, install the wheel for the interpreter that will import `ulang`. Use the [0.2 extension](../editors/vscode-u/README.md) with the new server.

## Refresh the editor

Build the matching `u-lsp` with `cargo build --locked -p u-lsp`. Install `u-language-0.2.1.vsix` in VS Code, then run **Developer: Reload Window**. If you have previously selected an executable, use **U: Select Language Server Executable** to point to the rebuilt binary. In a trusted folder the status bar should show **U · Pyright**.

The default now uses bundled Pyright for Python imports. If you previously enabled `u.python.autoInspectImports`, it remains inactive in this mode. To use the old runtime inspection workflow, choose **U: Configure Python IntelliSense** and select an inspection mode. Live inspection can run Python import code.

## Review existing source

1. Rename local identifiers that are now control-flow keywords. The additions are `break`, `continue`, `except`, `finally`, `raise`, `try` and `with`. Python attributes and keyword argument labels may use these words. For instance, `model.class` is a valid attribute.
2. Review adjacent comparisons. U now parses `a < b == c` as a chain. It tests `a < b` first and only evaluates `b == c` on success. To compare a boolean result with `c`, write `(a < b) == c`. The middle operand of a chain runs once.
3. Check names imported by wildcard. Explicitly import any name that should take precedence over an automatically provided [prelude function](../stdlib/core/README.md#prelude). For example, if you relied on `itertools.batched` returning Python tuples, use `use itertools` and call `itertools.batched(items, n)`. U's new [`batched`](collections.md#batching-a-stream) yields U arrays. Local declarations still take precedence. `int`, `float`, `str` and `bool` are callable in expressions and still denote primitive types in annotations.
4. Check Python values kept as `any`. A Python scalar subclass can carry methods, formatting and arithmetic that differ from its built-in base. Use a primitive annotation for a compatible underlying value, or an [explicit conversion](../stdlib/python/README.md#explicit-conversions) to invoke its conversion hook.
5. Review nested writes through a Python object. An ordinary read can convert a list or dictionary to a U snapshot. A write such as `optimizer.param_groups[0]["lr"] *= 0.5` now targets the live Python container. See [write semantics](../stdlib/python/README.md#write-through-a-python-container) for cases involving method calls and declared native container properties.
6. In a non-unit function, check what happens after `with` if a manager suppresses an error. For example, `with manager { return read() }` needs a fallback value or an explicit `raise` after the block. A simple `return 7` still exits directly. See [context manager typing](type-system.md#host-libraries-and-interfaces).
7. Check chained dictionary updates. `d.setdefault(key, []).append(item)` now appends to the stored array. A direct `d.get(key, fallback)` receiver also uses the stored entry on a hit. Save the result to a variable before changing it if you need an independent snapshot. See [dictionary examples](collections.md#look-up-a-key-with-a-fallback).

```u
let cursor = iter([3, 9, 12])
let i = 2
assert(0 < i++ < 10 && i == 3)
assert((i < 4) == true)
let left, right = cursor.next(), cursor.next()
left, right = right, left
assert(left == Some(9) && right == Some(3))
assert(collect(cursor) == [12])
```

### New declaration and iteration rules

The prelude now supplies `map`, `filter` and `next`. A wildcard from a Python module without a declared interface fills otherwise unknown names. Qualify the Python versions as `builtins.map`, `builtins.filter` and `builtins.next` when you need their Python behavior. Explicit imports, local declarations and wildcards from `.u` or `.ui` files introduce [ordinary bindings](type-system.md#host-libraries-and-interfaces) that can shadow the prelude.

For [native streams](collections.md#transform-and-filter-a-stream), use `filter((), items)` to test the items themselves. Pass a cursor to `next`. The existing `cursor.next()` method still returns an `Option`. The new `next(cursor)` function returns the item directly and raises a native error on exhaustion. Use `next(cursor, fallback)` for a default, or [`python.next(cursor)`](../stdlib/python/README.md#calls-operators-and-iteration) to propagate Python's `StopIteration`.

A [generator function](grammar.md#generator-functions) uses `fn*` and
returns `Iterator<T>`. Write an ordinary `fn` signature with that result
in an interface file. The `yield` and `from` spellings remain available
as names in ordinary functions. Existing typed iterators retain their
identity when passed to `iter`. A checked view of a custom cursor stops
permanently after its first `None`.

The [numeric C interface](native.md) accepts a mixture of `int` and
`float` parameters. Check each argument against the exact C type.
The trusted math table and explicit opt-in for other native calls are
unchanged.

## Keep the intended arithmetic

U integers are signed 64-bit values. Integer `/` still truncates toward zero. The new `//` operator rounds down. The `%` operator continues to use truncating division. Use a floating operand when computing a mean. Comments still begin with `#`.

```u
assert(-7 / 3 == -2)
assert(-7 // 3 == -3)
assert(-7 % 3 == -1)
let samples = [2, 3, 5]
let mean = sum(samples) / float(len(samples))
assert(3.33 < mean < 3.34)
```

For tensor masks, parenthesize each comparison before combining results with `&`, `|` or `~`. A chained comparison asks the intermediate value for a single truth value. Libraries can reject that operation for multi-element arrays.

```u scientific
use torch

let scores = torch.tensor([-1.0, 0.0, 0.25, 1.0])
let inside = (scores >= 0.0) & (scores < 1.0)
assert(scores[inside].tolist() == [0.0, 0.25])
```

## Check before running

From the project directory, use a shell with the new executables on `PATH`. Start with the following commands.

```sh
ulang info --json
ulang python-info
ulang check .
ulang fmt --check .
```

Skip `python-info` on a standalone build. Checking and formatting leave files unchanged with these options. Review diagnostics and rerun the project's tests with `ulang test`. For an unexpected runtime result, compare `ulang run --engine interpreter path/to/main.u` with `ulang run path/to/main.u` on repeatable input. Both execute the program and can produce external effects.

When updating a hand-written `.ui`, use [interface generation](../stdlib/python/README.md) as a reference. The `--static` mode reads local Python source and stubs. Live inspection runs import code and requires trusted packages. Keep handwritten refinements where a generated type is uncertain.

The 0.2 Linux verification covers 214 source cases and 37 project cases. Case F02 now checks that an integer passed to a `double` parameter is rejected in a mixed C signature. These cover the [existing audit](../tests/language/README.md). The [current verification guide](verification.md) adds differential execution, scientific packages, Python embedding, editor and distribution checks.
