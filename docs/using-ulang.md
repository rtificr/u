# Using U

Build `ulang` and `u-lsp` as described in the [quick start](../README.md). The examples below assume the executables are on `PATH`. Run a script with `ulang run hello.u` from any working directory.

## Find an operation

Run `ulang doc str::split` to read one declaration or `ulang doc --std --search predicate` to find boolean tests. Use `ulang doc --std --open` for the searchable library reference. From inside a U project, `ulang doc` builds its public API in `.u/doc/index.html`. The [documentation guide](documentation.md) covers `##` comments, `ulang doc --check` and `ulang test --doc`. The [naming guide](naming.md) explains mutation and copying.

## Run a small program

Use `-c` for a single argument containing U source. Use `-` for a UTF-8 stream. These shell examples use POSIX quoting.

```sh
ulang run -c 'print(6 * 7)'
ulang check -c 'let answer: int = 42'
printf '%s\n' 'let x=6' 'print(x * 7)' | ulang run -
printf '%s\n' 'print(42)' | ulang fmt - | ulang check -
```

Both run forms print `42`. For one-off experiments, `ulang run --echo -c 'sum(x ** 2 for x in range(5))'` prints `30`. The same flag works with a file or a stream. It displays the final expression once after the program succeeds, following REPL rules. Unit values, declarations, assignments, updates and a trailing semicolon suppress that result. Explicit `print` calls still run.

U checks the whole program and its imports before execution. `check` analyzes the same source without executing it. An inline program or unnamed stream resolves imports from the current directory.

When checking an unsaved buffer, pass its intended path with `--stdin-filename`. This selects the import directory, nearest project and diagnostic filename. The parent directory must exist. The file itself can be new or an existing ordinary file. An existing file stays unchanged.

```sh
printf '%s\n' 'let answer: int = 42' | ulang check - --stdin-filename draft.u
```

Use a `.u` path for `run`. The checker also accepts `.ui` interfaces. `--stdin-filename` requires `-`. The formatter reads one stream with `ulang fmt -` and writes the formatted source to stdout. Use `ulang fmt --check -` for a silent success on clean input and a nonzero status if formatting would change it.

On Unix, if a downstream reader such as `head` closes the pipe early, an uncaught broken stdout pipe ends `ulang` quietly with status 141. A U program can still catch a failed `print` with `try` and `except`.

## Work interactively

Run `ulang repl` from the directory where you want imports to resolve. In a trusted VS Code workspace, **U: Start REPL** opens a terminal beside the active U file or in a selected workspace folder. Try this session. The continuation prompt `..` appears while a block or expression is open.

```text
u> let xs = [1, 2, 3]
u> fn square(x: int) -> int {
..     x * x
.. }
u> :type [square(x) for x in xs]
[int]
u> [square(x) for x in xs]
[1, 4, 9]
u> :quit
```

A bare expression displays its value. A trailing semicolon suppresses that result. Declarations, assignments, updates and unit results stay quiet. Keep the next clause on the closing brace line, as in `} else {`, `} except as error {` or `} finally {`. Each completed submission is checked against the session so far, then the interpreter runs only the new statements. Bindings and imported modules stay live. The REPL keeps source in memory and writes no history file.

| Command | Behavior |
| --- | --- |
| `:type EXPR` | Show one expression's static type without evaluating it. A dynamic Python result can have type `any`. |
| `:cancel` | Discard unfinished input. |
| `:reset` | Clear U bindings and the U module cache. Restart the process to clear Python's module state or switch environments. |
| `:help` | List session commands. |
| `:quit` | Leave the session. End of input also exits. |

Syntax, type and native policy errors prevent the entire submission from running. At runtime, the REPL stops at the first error and preserves completed statements. You can retry a failed `let`, `const`, unpacking declaration or `use` with the same names. A failed `use` group introduces no aliases. No earlier code runs again.

For example, after `let scale = 6; let loss = scale / 0` reports division by zero, enter `let loss = scale * 7` and then `loss` to see `42`. Any changes to existing variables, loaded modules, Python objects or registered callbacks remain in effect.

Use `:reset` if the REPL reports a potentially partial declaration, such as a failing `mod` group or a public declaration. Also reset after editing an imported U source or interface, including dependencies of failed imports. The REPL always uses the interpreter and the standard native allowlist.

For a Python-enabled build, `ulang repl --python-env .venv` uses the selected virtual environment. Only import trusted packages. For example, with CPU PyTorch installed, keep a tensor and its gradient graph across submissions.

```text
u> use torch
u> let xs = torch.tensor([1.0, 2.0, 3.0])
u> let w = torch.tensor(2.0, requires_grad: true)
u> let loss = (xs * w).sum()
u> loss.item()
12
u> loss.backward()
u> w.grad.item()
6
```

Piped sessions omit prompts and return a nonzero exit status if any submission failed. For example, `printf '%s\n' 'let n = 6' 'n * 7' | ulang repl` prints `42`. Use `ulang run -` to check an entire stream before running any of it.

## Projects

```sh
ulang new weather-app
cd weather-app
ulang info
ulang check
ulang run
ulang test
ulang fmt --check
```

The skeleton contains `src/main.u`, `tests/main.u`, `u.toml` and `u.lock`. From `weather-app`, use `ulang new ../forecast --lib --name forecast` to create a sibling library with `src/lib.u`. Use `ulang init` to set up an existing folder. Package and dependency names start with a lowercase ASCII letter and may contain lowercase letters, digits, hyphens or underscores. An optional package version must be a semantic version.

Run `ulang add numpy` to install a Python package from PyPI. To add the U library, run `ulang add --path ../forecast`. This updates `u.toml` in the application.

```toml
[package]
name = "weather-app"
version = "0.1.0"

[dependencies]
forecast = { path = "../forecast" }
```

The key `forecast` identifies the dependency in the manifest and diagnostics. Import its `src/lib.u` with `use forecast`. Other modules under `src` keep their own names. For example, `../forecast/src/temperatures.u` becomes `use temperatures`. Paths in `u.toml` are relative to the declaring manifest. Each package declares its own direct dependencies. A missing dependency, duplicate TOML key, unsupported dependency form or dependency cycle fails checking.

U also resolves Git dependencies and version requirements from a local U registry. Run `ulang sync --locked` after cloning a project. Commit `u.toml` and `u.lock` and, for Python projects, `pyproject.toml` and `uv.lock`. See the [package guide](packages.md) for versions, shared caches and offline installation.

## Commands

| Command | Behavior |
| --- | --- |
| `ulang repl` | Start a [checked interactive session](#work-interactively) with persistent bindings and imports. |
| `ulang run [file.u]` | Check the entry and its reachable graph, then execute that exact source snapshot. The default entry is `src/main.u` in the nearest project. |
| `ulang check [file or directory]` | Parse and type-check without execution. No path checks every source and interface under the project's `src` and `tests`, including unused files. One file checks that root and its imports. |
| `ulang check --style [path]` | Check [declarations and standard member names](naming.md#check-spelling) as well as types. Combine with `--short` or `--json` for editors and CI. |
| `ulang check --short [path]` | Print one error per line on stderr. Each starts with an absolute path and one-based line and UTF-16 column, as in `/tmp/main.u:3:12: error: …`. |
| `ulang check --json [path]` | Emit an array of diagnostics with file path, severity, message, and half-open UTF-8 byte offsets `start` and `end`. A successful check emits `[]`. Discovery failures and malformed project manifests also produce an array. |
| `ulang test [file or directory]` | Run one script, a selected directory, or the project's `tests`. Each test gets a fresh process, including its Python module state. Failed tests do not hide later tests. The summary and exit status cover the entire selection. |
| `ulang fmt [file or directory]` | Format `.u` and `.ui` files with four-space indentation, normalized spacing and a final newline. With no path, use the project's `src` and `tests`. |
| `ulang fmt --check [path]` | List affected paths without writing. Return a failure status if any file would change. |
| `ulang info [path] [--json]` | Report the CLI version, project, entry, direct dependencies and Python selection for a file or directory. Defaults to the current directory. |
| `ulang python-info [--python-env DIR]` | Show the linked CPython version, selected executable, prefix and actual import path. Available in builds with Python. |
| `ulang python-stub MODULE [-o FILE]` | Import a trusted module in a child interpreter and emit a checked `.ui` draft. The default is stdout. An existing file is never overwritten. See [generation options](../stdlib/python/README.md#generating-an-interface). |
| `ulang python-stub --static MODULE [-o FILE]` | Parse local `.pyi` or `.py` files under the current directory with a trusted, isolated interpreter. Missing or invalid input fails without importing the module. Output rules are the same as above. |
| `ulang export-pyi SOURCE.u [-o FILE.pyi]` | Check a U module and emit [Python type information](../crates/u-python-ext/README.md#type-check-a-python-import) for a scoped import. Works with the standalone CLI. Prints to stdout or creates a new file. |
| `ulang new PATH [--lib]` | Create an application or library in a new directory. An existing path is left intact. |
| `ulang init [PATH]` | Initialize a U project in an existing folder. Use `--bare` for metadata only. |
| `ulang add NAME` / `ulang remove NAME` | Update the project's Python packages. Use `--native` to select the local U registry. |
| `ulang sync [--locked]` | Resolve and install package dependencies. Use `--locked` to require current locks. |
| `ulang tree` | Inspect the resolved U and Python dependency trees. |
| `ulang build` | Check and bundle portable U sources into a [source archive](u-archives.md). |

An explicit project root uses the same selection rules as running inside it. With no path or a project root, `ulang test` runs each script from the project root so relative fixture paths work from any subdirectory. An explicit test file or a directory without its own `u.toml` keeps the caller’s working directory. Relative `--python-env` paths always start at the caller’s directory. A standalone script does not need a manifest. An existing malformed manifest is always a project error during checking or execution, including when the entry file is supplied explicitly.

`ulang info` inspects the filesystem without running the program or starting Python. In its JSON output, `project` is null for standalone scripts. A project includes its root, entry path, `entryExists` flag and a map from dependency names to their source directories. The `python` object shows whether this CLI embeds Python, the selected environment and the interpreter path or command for inspection. Use `ulang python-info` when you want to initialize the linked interpreter and verify its actual import path.

`run` and `test` default to `--engine auto`. The [bytecode VM](vm.md) handles eligible scalar programs, including loops, direct calls and recursion. Automatic mode selects the interpreter before execution when the program needs unsupported features such as imports. Use `--engine interpreter` to force that backend. With `--engine bytecode`, unsupported programs fail before the first instruction.

In Python-enabled builds, use `--python-env DIR` to select a virtual environment. A managed project's `.venv` takes precedence over a different environment inherited from the shell. For one invocation, add a Python requirement with `ulang run --with requests script.u`. See [Python packages](python-packages.md) for automatic setup and explicit overrides.

Arguments after `--` are delivered to Python as `sys.argv[1:]`, preserving spaces and leading hyphens. Inline code sets `sys.argv[0]` to `-c`. Standard input sets it to `-`, including when a virtual filename is supplied.

```sh
ulang run -c 'use sys; print(sys.argv[1])' -- 'two words'
ulang run examples/python-pytorch/mnist.u -- --help
```

Raw native bindings require the separate [native trust option](native.md). Neither `check` nor `fmt` needs this option.

## Gradual types

Bindings infer a type from the initializer. Annotate a binding or function when a value needs to satisfy a contract.

```u
fn add(left: int, right: int) -> int: left + right
let total: int = add(right: 3, left: 2)
assert(total == 5)
```

Function parameters are typed. Choose `any` for a dynamic boundary. A function without a result annotation returns `()` and discards its tail expression. Both the compact and block forms follow this rule.

```u
fn log(message: str) { print(message) }
fn square(value: int) -> int: value * value
log("A square")
print(square(6))
```

Default parameters can be omitted. In this example the comprehension filters values before calling `add`. The loop unpacks each pair, skips one row and updates the total in place.

```u
fn add(left: int, right: int = 1) -> int: left + right
let values = [add(x) for x in [1, 2, 3] if x > 1]
assert(values[0] == 3)

let total = 0
for (left, right) in [(1, 2), (0, 4), (3, 5)] {
    if left == 0 { continue }
    total += add(left, right)
}
assert(total == 11)
```

Known type errors are diagnosed before execution. A dynamic result assigned to a concrete annotation is checked at runtime. See [type rules](type-system.md) for gradual calls, data structures and nominal declarations.

## Pass arguments by position or name

Parameters before `/` take positional arguments. A bare `*` makes the remaining parameters keyword-only. To gather extra arguments, use `*values: T` for an array of positional values and `**weights: T` for a dictionary of keyword values. In each case `T` describes one value.

```u
fn scale(value: int, /, *, factor: int = 2) -> int: value * factor
assert(scale(6, factor: 7) == 42)

fn total(base: int, /, *values: int, **weights: int) -> int {
    base + sum(values) + sum(weights.values())
}
let extras = [2, 3]
let options = {"bonus": 36}
assert(total(1, ...extras, ...:options) == 42)
```

At a call site, `...extras` expands an iterable into positional arguments. Use `...:options` to supply keywords from a mapping with string keys. Supply the positional arguments first. A reserved word is legal as a label or a member name, for example `tool.run(class: 3)` or `tool.class`.

## Build and consume collections

Each stage below returns an iterator until `collect` builds an array. The string methods are unbound functions, so each one takes the item as its receiver.

```u
let ids = {"red": 0, "blue": 1}
let encoded = " Red \nBlue\nRED"
    .splitLines()
    .iter()
    .map(str::toTrimmed)
    .map(str::toLowercase)
    .map(|name| ids[name])
    .collect()

assert(encoded == [0, 1, 0])
assert(encoded.sum() == 1)
assert(encoded.min() == 0 && encoded.max() == 1)
assert(encoded.map(|x| x == 1).anyOf())
assert(encoded.map(|x| x >= 0).allOf())
```

`sum` can start from a supplied value. `min` and `max` return the first tied winner and accept a named `key`. A named `default` handles an empty iterable. `anyOf` and `allOf` stop once the answer is known. See [Working with collections](collections.md) for array methods such as `extend` and `reverse`, string operations, dictionary snapshots and iterator behavior.

## Imports and interfaces

Given `use forecast` in `src/weather.u`, the resolver looks for `src/weather/forecast.u`, then `src/forecast.u`, then the package source root and its direct dependencies. A `main.u` file starts in its own directory. Tests also see the package's `src`. Two different direct dependencies providing the same module produce an ambiguity diagnostic. A local match takes precedence.

* `use lib as tools` binds a module. `use lib.answer as n` imports a public binding. `use lib.{answer, run as start}` groups imports and `use lib.*` imports public names.
* A dotted import first checks whether its prefix names a U module with an exported member. Otherwise the whole path can name a submodule. `mod path` specifically requires a U implementation.
* Module scopes are isolated. A module is initialized once per interpreter. Functions and initializers resolve nested imports relative to the file defining them. Cycles produce a diagnostic with the import chain.
* A sibling `lib.ui` documents a subset of `lib.u`. Its module path, types, parameter labels, mutability and public symbols must agree with the implementation. A matching local source never inherits an unrelated dependency's interface.
* If no U source exists, `use` can name a Python module or member. An optional `.ui` supplies static declarations. An unknown external package stays dynamic until import at runtime. The checker never executes Python to guess a signature.

For a checked example, see [readings.ui](../examples/python-local/readings.ui), [the implementation](../examples/python-local/readings.py) and [the U caller](../examples/python-local/main.u).

## Formatting and discovery

Formatting verifies that the significant token text is unchanged. Physical newlines, carriage returns and spaces inside strings survive formatting. Unclosed strings and unmatched delimiters are refused. Discovery skips file and directory symlinks, `.venv` folders and other Python environments marked with a `pyvenv.cfg` file, dependency caches and generated directories marked `CACHEDIR.TAG`. Both CLI and editor use the same formatter.

The CLI stages all edits, checks for concurrently changed inputs, preserves file permissions and replaces each file atomically. The batch is not a filesystem transaction. A failure during the final sequence of replacements can leave earlier files formatted.

## Python modules

```u
use math.sqrt
use builtins
use statistics as stats
use python

let values = [1, 9, 25]
let roots = python.list(builtins.map(sqrt, values))
print(stats.mean(roots))
```

Use ordinary imports for fixed module names. Reserve `python.importModule` for computed paths. Python calls accept positional arguments followed by `name: value` keyword arguments. The [Python guide](../stdlib/python/README.md) covers indexing, callbacks, identity and environment selection.

## Handle runtime errors

Check for a specific Python exception first. An optional final `except as other` catches the remaining failures. A native U error arrives as a message string. This example prints a friendly message on a bad integer and propagates any other error.

```u
use builtins
try {
    print(builtins.int("not a number"))
} except builtins.ValueError as error {
    print("Expected an integer")
} except as other {
    raise other
} finally {
    print("Finished parsing")
}
```

Use `raise error` with a message or a Python exception. Inside a handler, bare `raise` propagates the original failure with its diagnostic. A `finally` block runs on normal completion, failure and early return. Syntax and type errors are reported before the program starts.
