# Documenting U APIs

Use `ulang doc` to look up a call, browse the standard library, generate API documentation for a project or run its examples. The CLI reads the same declarations and `##` comments as the language server.

## Look up an item

```sh
ulang doc str.split
ulang doc --std 'int()'
ulang doc --std --search 'lazy iterator'
ulang doc --std --open
```

`ulang doc str.split` prints the signature, effects, examples, related calls and source location in the terminal. Use a short name when it identifies a single declaration. In the standard library, `int` selects the type and `int()` selects the conversion function. In a signature, arguments before `/` are positional only. Arguments after a bare `*` require names. A default shown as `...` is supplied by the implementation.

Inside a package, item lookup tries the project first, then the standard library. Use `--std` to select the bundled API or `--path .` from the package root to limit lookup to the package. Search matches all the words you supply across names, signatures, effects and documentation.

In the browser, press `/` or `s` to search. Use the arrow keys and Enter to select a result. Escape leaves search. Filter by group, declaration kind or effect to compare, for example, every array method that mutates its receiver. A heading’s link gives a stable fragment such as `#str.split/examples`. **Source** shows the declaration and its location. The theme follows the system unless you choose light or dark.

`ulang doc --std` writes `.u/doc/std/index.html` under the working directory. The page contains the data, styles and SolidJS application in a single offline file. No server, Node installation or Python environment is required to read it. Terminal and JSON output work without a browser.

## Document a library

```sh
ulang new --lib vector-tools
cd vector-tools
ulang doc --check --test
ulang doc vector_tools.add
ulang doc --open
```

The new library contains a documented function in `src/lib.u`. The package name in `u.toml` is `vector-tools`. The U import and documentation paths use `vector_tools`.

To extend it, replace the contents of `src/lib.u` with the following. Each example runs as a separate U program, so it imports the function it uses.

```u
##! Numeric helpers for training batches.

## Returns the sum of two integers.
##
## # Examples
## ```u
## use vector_tools.add
## assert(add(2, 3) == 5)
## ```
## @effect Computes
## @see is_even
pub fn add(a: int, b: int) -> int {
    a + b
}

## Tests whether an integer is divisible by two.
##
## See [addition](add) for a related calculation.
##
## # Examples
## ```u
## use vector_tools.is_even
## assert(is_even(8))
## assert(!is_even(9))
## ```
## @effect Predicate
pub fn is_even(value: int) -> bool {
    value % 2 == 0
}
```

Run `ulang doc --check --test` again from the package. Both examples should pass. In the [VS Code extension](../editors/vscode-u/README.md), the snippets `udoc`, `udocmod` and `udocsee` insert a declaration block, a module introduction and a related link respectively.

## Write a useful contract

Start with a one-sentence summary that describes the result. Put documentation above any decorators. Use a line containing only `##` between paragraphs. A blank source line ends the block, so keep the last comment next to the declaration. Use a single `#` for implementation notes.

| Form | Meaning |
| --- | --- |
| `##!` at the start of a file | Describe the module. A license header can precede it. |
| `##` immediately above a declaration | Describe the item, member or enum variant. |
| `## # Examples` | Demonstrate the common case with assertions. |
| `## # Errors` | Describe failure conditions, including what can change before an error. |
| `## @effect Mutates, Raises` | Attach searchable effects. Put comma-separated tags on the same line. |
| `## @see Meter.read, reset` | Link other declarations by qualified or relative ID. |
| `## @alias Meter.read` | Identify the canonical target of an older spelling. The declaration still needs its implementation. |

The reference renders paragraphs, lists, headings, inline code, emphasis and fenced examples. Link to an item with `[addition](add)`, a heading on this page with `[examples](#examples)` or another item’s heading with `[addition examples](add#examples)`. Use `@see` to list a related declaration under **See also**. External URLs and raw HTML remain text.

Project references also include the bundled standard library offline. Link to it with `## @see Dict.get_option, Option` or `[an example](Option.unwrap_or#examples)`. Local definitions take precedence. Use `prelude.sum` for the built-in if your module defines `sum`. Use the **Standard library** link in the sidebar to search the library and **Back to project** to return. Project search results, JSON and documentation tests contain only project items.

An optional `.ui` interface can document a Python module without importing it.

```ui
##! Metrics computed by the host.
module metrics

## Returns the number of correctly classified rows.
## @effect Computes
fn hits(scores: [float], /, *, threshold: float = ...) -> int
```

## Describe effects

Use the [naming conventions](naming.md) to choose a name and `@effect` to help readers find calls with the same behavior. For example, `## @effect Mutates, Raises` describes an operation that can change its receiver and can fail. Identify which receiver, reference or shared resource changes and what happens on failure. A local edit to an [ordinary U instance passed by value](runtime.md#copies-references-and-mutation) affects the function’s copy.

| Standard library labels | What to describe |
| --- | --- |
| `Reads`, `Computes`, `Predicate` | Which value is read, calculated or tested. A predicate returns `bool`. |
| `Mutates`, `Raises`, `I/O` | Which objects or resources can change, which references remain valid and what can fail. |
| `View` | Which source slots the result reads and writes. |
| `Shallow copy`, `Deep copy` | Which storage is new. A shallow copy shares nested values. `deep_copy()` recursively copies ordinary U data. |
| `Snapshot` | Which values are captured under U’s ordinary value and reference rules. |
| `Lazy`, `Consumes` | When callbacks run and how far the input cursor advances. |
| `Handle`, `Adapter` | Which foreign object retains its identity or how a callback crosses the language boundary. |
| `Alias` | The earlier spelling. Pair this label with `@alias` pointing to the preferred declaration. |

Projects can add their own labels. The reference displays and indexes the labels you write. Describe costs and limits in the prose where they matter.

## Check and test documentation

| Command | What it does |
| --- | --- |
| `ulang doc --check` | Check summaries, local links and headings, alias targets and cycles, naming contracts and example fences. No project code runs. |
| `ulang test --doc` or `ulang doc --test` | Run documentation examples only. Use `ulang test` separately for the project’s ordinary tests. |
| `ulang doc --check --test` | Check the documentation and test the examples in one invocation. |

Use `ulang doc vector_tools.add --test` for one declaration. For a standalone file, `ulang test --doc helpers.u` is equivalent to `ulang doc --path helpers.u --test`. The `--check` flag alone checks the fences and their flags without type-checking the code inside. To type-check an example without running it, use `u,no_run` with `--test`.

`--check` compares names, declared types and effects. A function marked `Predicate` or named with `is_`, `has_`, `can_` or `should_` must return `bool`. An `as_` or `to_` operation must return a value and cannot be labeled `Mutates`. For collections, use `View` for `as_` and `Shallow copy` for `to_`. Reserve `Deep copy` for `deep_copy()`. Use assertions to show which writes reach the original.

**Run examples only from trusted projects.** Each executable example runs in a fresh process with the usual permissions of `ulang run`, including access to installed Python code. The CLI does not install dependencies for examples. Run `ulang sync --locked` first if the project needs additional packages.

| Fence label | What the test expects |
| --- | --- |
| `u` | The example checks and runs successfully. Use `assert` to verify a result. |
| `u,no_run` | Type checking succeeds. The example is never executed. |
| `u,compile_fail` | Checking reports a failure. |
| `u,should_panic` | Checking succeeds and execution raises an unhandled error. |
| `u,ignore` | The example is displayed and skipped. |

Use at least three backticks or tildes. Label a U example `u`, `U` or `ulang` and separate its optional flag with a comma. Other languages are displayed without execution. A CLI built without Python still documents the bridge and skips its bundled Python examples. Generation, lookup, search and JSON export never run project code.

## Select what to document

| Command | Scope or output |
| --- | --- |
| `ulang doc` | The nearest package’s public API. Falls back to the standard library outside a project. |
| `ulang doc --std` | Bundled prelude, types, interfaces, collections and CPython bridge. |
| `ulang doc --path file.u` | One implementation. Also accepts a `.ui` file, directory or package root. |
| `ulang doc --document-private-items` | Include private declarations, also spelled `--private`. |
| `ulang doc -p model` | One [workspace](workspaces.md) member. |
| `ulang doc --workspace` | Build a separate reference in each member’s own directory. |
| `ulang doc --workspace --json` | Emit one JSON array of references in package-name order. |
| `ulang doc -o public/api --no-source` | Write `public/api/index.html` without source snippets. |
| `ulang doc --json` | Emit the reference as JSON without writing HTML. Add an item name for one object or `--search TERM` for a list. |

In a package, the public reference starts at `src/lib.u`, falling back to `src/main.u`. It includes exported declarations, their members and variants, and follows `pub mod` into other files. For example, `pub mod stats` exposes the public API of `src/stats.u`. A summary above `pub mod stats` and a `##!` introduction in that file form one entry. A private `mod stats` keeps the module and its examples out of the public reference.

Use `ulang doc --path src` to scan a directory without a manifest. Packages with neither entry file also use this scan. It includes public declarations from loose files, even those in private modules, and static `.ui` interfaces. When `.u` and `.ui` files share a path, the implementation wins. Use `--private` to include private declarations and loose files in a package.

Project HTML goes into `.u/doc/index.html` by default. A relative `-o` path starts in the working directory, or in the selected member when using `-p`. Select one member for `--open`, `--path` or a custom output directory. The CLI protects unrelated `index.html` files and rejects symlinks in explicit input and output paths.

Review the result before sharing it. Public function bodies can appear in **Source**. `--no-source` removes snippets while retaining signatures, default arguments, relative paths and line numbers.

To work on the reference UI itself, see the [SolidJS and TypeScript build](../tools/doc-ui/README.md).
