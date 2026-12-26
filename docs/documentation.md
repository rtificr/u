# Documenting U APIs

`ulang doc` reads U declarations and their `##` comments. Use it to inspect a signature, generate an offline reference or test examples.

## Look up an item

```sh
ulang doc --std Array::getOption
ulang doc --std 'Option::Some()'
ulang doc --std Option::None
ulang doc --std 'int()'
ulang doc --std Iterator
ulang doc --std --search 'left.map'
ulang doc --std --search 'lazy iterator'
ulang doc --std --open
```

Inside a package, a lookup tries project items first, then the standard library. Use `--std` for the bundled API or `--path .` to stay within the project. A short name works when it identifies one item. `int` selects the primitive type, `int()` its conversion function. Earlier standard spellings resolve to the canonical entry.

The terminal shows call forms, effects, examples, related declarations and source locations. A type page includes member signatures and implementations. Search matches all the supplied words across names, signatures, effects and prose. Paste a declaration to put exact matches first.

Open **Chained calls** on `Iterator` or `Iterable` to see which prelude functions accept the receiver. For instance, `left.map(f, right)` passes two items to `f` at each step. A method defined by the type wins over a prelude function with the same name. On an iterator, `items.next()` returns an `Option` and the free function `next(items, fallback)` returns the item or its fallback.

```u
let left = [1, 2].iter()
let sums = left.map(|a, b| a + b, [3, 4], strict: true)
assert(sums.next() == Some(4))
assert(next(sums, 0) == 6)
assert(next(sums, 0) == 0)
```

| Signature notation | How to call it |
| --- | --- |
| `value.method(args)` | Use the bound receiver. A function in scope can also take `value` as its first argument. |
| `Type::method(value, args)` | Supply the receiver explicitly. Use `&value` to edit the original or create a view of it. Enum functions follow their declared parameters. |
| `Meter(value: T) -> Meter<T>` | Call `Meter(12)` to construct an instance. Its class page shows the parameters accepted by `init`. |
| `Option::Some(T, /) -> Option<T>` | Pass tuple payloads by position, as in `Option::Some(12)`. |
| `Reading::Fault(*, code: int, message: str) -> Reading` | Supply every field by name, in any order. |
| `Option::None: Option<T>` | Use a unit variant directly, without parentheses. |
| `/` | Arguments before this marker are positional only. |
| `*`, `*args`, `**kwargs` | A bare star introduces named-only parameters. A starred parameter collects extra positional arguments, a double star extra named arguments. |
| `= ...` | The implementation supplies the omitted default. |
| `A \| B` | The checker can infer either result type. |

Append `()` to a callable name in a lookup, as in `ulang doc 'Meter()'`. This selects the declaration without calling it.

A U class inherits the nearest `init` in its hierarchy. Its class page keeps the original parameter names, argument modes and default expressions while showing the subclass as the result. The checker follows import aliases across the files selected for the reference. An unspecialized base class contributes `any` for its type parameters. Type parameters declared on `init` itself stay generic.

A class with no initializer in its hierarchy takes no arguments. Platform types, decorated classes and classes whose inherited initializer cannot be resolved omit the constructor. If a parent lives in another file, document the package or containing directory so the reference includes both declarations.

Linked core declarations can show a narrower contract in the source panel. Read the displayed overloads for optional arguments and accepted call forms.

The generated page is a single offline HTML file. Press `/` or `s` to search, use the arrow keys and Enter to select a result, and Escape to leave search. Filter by group, item kind or effect. Link to a method on its type with `#Array/method.getOption` or open its own page with `#Array.getOption`. Reading the reference requires only a browser.

## Document a library

```sh
ulang new --lib measurements
cd measurements
ulang doc --check --test
ulang doc measurements.add
```

Append these functions to `src/lib.u`. Keep the generated `add` function for the starter test. Each example imports what it needs because it runs as a separate program.

```u
## Multiplies each reading by a factor and returns a new array.
##
## # Examples
## ```u
## use measurements.scaled
## let raw = [2, 4, 5]
## assert(raw.scaled(3) == [6, 12, 15])
## assert(raw == [2, 4, 5])
## ```
## @effect Computes
## @see isValid, Array::len
pub fn scaled(values: [int], factor: int) -> [int] {
    [value * factor for value in values]
}

## Returns true for a nonempty batch with no negative readings.
##
## See [scaling](scaled#examples) for a transformation.
##
## # Examples
## ```u
## use measurements.isValid
## assert(isValid([2, 3]))
## assert(!isValid([-1, 3]))
## ```
## @effect Predicate
pub fn isValid(values: [int]) -> bool {
    !values.isEmpty() && values.iter().map(|n| n >= 0).allOf()
}
```

Run `ulang doc --check --test` again, then `ulang doc --open`. The [VS Code extension](../editors/vscode-u/README.md) provides `udoc`, `udocmod` and `udocsee` snippets.

## Write a useful contract

Begin with the result or visible change. Explain failure conditions, evaluation order and costs where callers need them. Keep the block adjacent to the declaration or its first decorator. A blank source line ends the block. Use a single `#` for private implementation notes.

| Form | Purpose |
| --- | --- |
| `##!` at the start of a file | Introduce the module. A license header may precede it. |
| `##` above a declaration | Document a function, type, field, method or variant. Use a line containing only `##` between paragraphs. |
| `## # Examples` or `## # Errors` | Start a section with a linkable heading. |
| `## @effect Mutates, Raises` | List searchable effects, separated by commas. |
| `## @see Meter::read, reset` | Link related declarations by qualified or relative name. |
| `## @alias Meter::read` | Point an existing declaration to a preferred one. The old declaration still needs an implementation. |

Use `[examples](#examples)` for a local heading, `[read](Meter::read)` for a declaration and `[usage](Meter#method.read.examples)` for a section on a member. Local declarations take precedence. Qualify a shadowed built-in as `prelude.sum`. Project HTML includes the bundled library for offline links. Project JSON, search and tests stay scoped to the project.

A `.ui` file can document a host module without importing it. A host class shows a constructor only when the interface declares `init`. Call its bound methods through an instance, as in `samples.mean()`.

```ui
##! Classification metrics.
module metrics

## Counts the scores that meet the threshold.
## @effect Computes
fn hits(scores: [float], /, *, threshold: float = ...) -> int
```

## Describe effects

Use [names](naming.md) and effects together. For example, a function taking `&Batch` can edit its caller’s storage. A local edit to an ordinary `Batch` argument affects the function’s copy.

| Labels | What callers need to know |
| --- | --- |
| `Reads`, `Computes`, `Predicate` | What the call exposes, calculates or tests. |
| `Mutates`, `Raises`, `I/O` | Which storage or resource changes and what remains after an error. |
| `View`, `Shallow copy`, `Deep copy`, `Snapshot` | Which slots and nested objects stay shared. |
| `Lazy`, `Consumes` | When callbacks run and how far a cursor advances. |
| `Handle`, `Adapter` | Which object keeps its identity across a language boundary. |
| `Alias` | Which API the declaration forwards to. Pair this with `@alias`. |

Projects may add their own labels.

## Check and test documentation

`ulang doc --check` validates summaries, links, headings, alias cycles, naming contracts and fences without executing code. Names beginning with a complete `is`, `has`, `can` or `should` word and items labeled `Predicate` must return `bool`. Operations named with `as` or `to` must return values and cannot claim `Mutates`. Use `View` for collection projections, `Shallow copy` for new outer slots and `Deep copy` for `deepCopy()`.

`ulang doc --test` or `ulang test --doc` tests each example in a fresh process. Combine both steps with `ulang doc --check --test` or select a single declaration with `ulang doc measurements.scaled --test`. Run ordinary project tests separately with `ulang test`.

| Fence label | Expected result under `--test` |
| --- | --- |
| `u` | Checks and runs successfully. Use `assert` to verify a result. |
| `u,no_run` | Type checking succeeds. Execution is skipped. |
| `u,compile_fail` | Type checking fails. |
| `u,should_panic` | Checking succeeds and execution raises an unhandled error. |
| `u,ignore` | Display the example and skip it. |

Use at least three backticks or tildes. The labels `U` and `ulang` also work. Separate one optional flag with a comma. Other languages are displayed as text.

**Only test examples from trusted projects.** Execution has the permissions of `ulang run`, including access to installed Python code. Run `ulang sync --locked` first when dependencies are required. The test runner skips automatic synchronization. A CLI built without Python still documents the bridge and skips its bundled Python examples.

## Select what to document

| Command | Scope and output |
| --- | --- |
| `ulang doc` | Public package API in `.u/doc/index.html`. Outside a project it selects the bundled library. |
| `ulang doc --std` | Bundled prelude, types, interfaces and Python bridge in `.u/doc/std/index.html`. |
| `ulang doc --path helpers.u` | A `.u` or `.ui` file, directory or package root. |
| `ulang doc --private` | Include private declarations. Also spelled `--document-private-items`. |
| `ulang doc -p model` | One [workspace](workspaces.md) member. |
| `ulang doc --workspace` | A reference per member. Add `--json` for an array in package-name order. |
| `ulang doc -o public/api --no-source` | Write `public/api/index.html` without source snippets. |
| `ulang doc --json` | Emit the model. Add a name for one item or `--search TERM` for matching items. |

The public API starts at `src/lib.u` or `src/main.u` and follows `pub mod` declarations. Module comments on the declaration and in its file form one entry. `--path src` scans loose files directly, including public declarations in private modules and standalone `.ui` files. An implementation wins when a `.u` and `.ui` share a path. Use `--private` for private declarations and loose files in a package.

The checker infers unannotated `let`, `const` and field types from files selected for the reference. If `src/lib.u` declares `pub mod math` and `math.double` returns `int`, the package reference shows `pub let answer = math.double(21)` as `pub let answer: int`. Selecting only `--path src/lib.u` leaves `math.u` outside the reference. Missing modules, import cycles and unavailable host interfaces can leave a type as `any`. Inference never runs an initializer or loads an external dependency.

JSON includes a primary `signature` and optional `overloads`. A class exposes its construction call in `constructorSignature`. U methods, enum functions and variants expose their `Type::name` forms in `qualifiedSignatures`. An entry can also list `alternateNames` and `implementations`. Each implementation gives its header and method IDs. `inferred` marks a binding whose type came from the checker. `intrinsic` marks a runtime-backed function.

Select one member for `--open`, `--path` or a custom output directory. Relative output paths start in the working directory or selected member. The CLI protects unrelated `index.html` files and rejects symlinks in explicit paths. Review public bodies before sharing. `--no-source` removes snippets while retaining declarations, default arguments, relative paths and line numbers.

For UI development, see the [SolidJS and TypeScript build](../tools/doc-ui/README.md).
