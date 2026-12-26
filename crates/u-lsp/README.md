# U language server

Build with `cargo build --locked -p u-lsp` and launch `u-lsp` on stdio. For the VS Code client and installation instructions, see [editors/vscode-u](../../editors/vscode-u/README.md).

## Editor behavior

### Working with U libraries

Run `ulang add --path ../my-lib` to add a local library. For a published package, use `ulang add --native my-lib@^1` with your U registry. After cloning a project, run `ulang sync --locked` in its directory to install the versions in `u.lock`. Native package resolution reads only local U source and project metadata. The server never fetches, installs or runs U dependencies.

Type `use my_` to complete `my_lib` for a library with `src/lib.u`. A renamed dependency uses the alias in `u.toml`, with hyphens replaced by underscores. Type `use my_lib.` for its public members. Go to Definition opens the source selected by the project lock. Rename and formatting protect immutable sources under `.u/packages/`. Missing installations and malformed locks produce diagnostics in the responsible project. Fixing the files or running sync refreshes open buffers.

### Editing and navigation

Type `str::` to list functions with an explicit receiver. In `words.iter().map(str::len).collect()`, the editor infers an array of integers. Signature help for `str::len(` includes the string argument. For `word.len(` the receiver is already bound. Dot completion also lists functions in scope that accept the receiver, with a declared member taking precedence. Go to Definition follows each call to its declaration.

The server indexes the compiler's declarations and lexical scopes. Renaming a binding in a list, dictionary or generator comprehension updates its uses in filters, later clauses and result expressions. The original iterable still resolves names in its outer scope. Destructured bindings get individual definitions and type hints, including nested pairs from `enumerate(zip(xs, ys))`. In `let first, ...middle, last = values`, the editor infers an array for `middle` and counts `last` from the end. A rename changes only the identifier after the dots.

In `left, right = right, left`, both targets refer to existing declarations. Hover and completion use the previous values on the right and the new values after the assignment. This also works with nested targets, rest arrays and inspected Python results. The discard `_` never renames a surrounding variable.

Repetition with an `int` count preserves the type of a string or array in either operand order. For example, `let pads = 8 * [tensor]` keeps the tensor's methods available on `pads[0]`. Repetition is shallow, so the elements share the original tensor. In `let views = (tensor, array) * 2 + (scores,)`, completion and navigation follow the tensor at `views[2]`, the array at `views[3]` and the scores at `views[-1]`. A positive integer literal gives a tuple its exact repeated shape within the checker's type budget. Empty results, computed counts and over-budget tuples stay dynamic. The editor also uses declared callback inputs in repeated and concatenated literals while a member name is unfinished.

For `fn* rows() -> Iterator<Row>`, completion follows the declared item type through loops and cursor operations. In `rows().next().map(|row| row.read())`, the editor suggests members of `Row` as soon as you type `row.`. Signature help shows one parameter for `maybe.map(transform)` and two for `Option::map(maybe, transform)`. A corresponding `.ui` declaration for the generator uses `fn rows() -> Iterator<Row>`. Inside a generator, the editor suggests `yield` in blocks that can suspend and `from` after `yield`. Both words remain ordinary names in other contexts. Rename rejects edits that would turn a call into a yield or a yielded value into delegation.

In `map(|row, tag| row.encode(tag), rows(), labels, strict: true)`, the editor infers each callback parameter from its own iterable. Signature help shows `strict` as a keyword-only option. `filter(predicate, rows())` and `filter((), rows())` both preserve the row type. With `iter(read, sentinel)`, the item type comes from the zero-argument call to `read`. `next(cursor)` yields the item type, `next(cursor, fallback)` also allows the fallback type, and `cursor.next()` returns `Option<T>` for a U iterator. These hints follow aliases and inspected Python declarations without advancing a cursor or calling user code.

Completion, hover, signature help, navigation and inlay hints share the same source and inspected declarations. Inference follows generic return types, callback arguments, compound assignments, context manager entry values and chained calls. It tracks field access, subscripts, slices and tensor ellipses. An `except` binding is visible only within that handler. An inspected exception class provides instance members there. An unfinished member access or call can often retain the surrounding scope. Recovery cannot authorize an extra Python import.

A client with snippet support can insert required arguments as tab stops, including keyword-only labels. Signature help preserves `/`, `*`, defaults and variadic annotations. In a U function body, `*items: T` has type `[T]` and `**options: V` has type `dict<str, V>`. Go to Definition on an extra keyword opens the collector parameter. Renaming the collector leaves those keys unchanged. Literal tuple, list and dictionary spreads supply known positions and labels. A dynamic expansion leaves the remaining positions uncertain.

A function selected from an inferred collection keeps its calling convention. For `let ops = [scale]`, signature help on `ops[0](` shows the defaults and keyword labels of `scale`. A literal tuple index selects that field's own signature. When an array, dictionary or branch can yield different functions, the editor offers only shared argument names. A shared default appears as `= ...` when all alternatives allow omission. An explicit `fn(int) -> int` annotation exposes exactly one positional argument.

In `sorted(rows, key: |row| row.score())`, the editor infers the type of `row` from the iterable. Hover, completion and type hints also use the callback type declared by a function or a typed `let`. The editor keeps these hints in branch results, return values and typed collections, including when completing an unfinished `row.`. An explicit `any` stays dynamic, as does a parameter with no known callback contract.

For a class `Stage<T, R>` with `fn init(row: T, op: fn(T) -> R)`, the editor uses the first argument to infer the callback input. Given a `Row` whose `label()` returns `str`, `Stage(row, |x| x.label())` produces `Stage<Row, str>`. Named functions and constructors imported through a `.ui` alias work the same way. An overloaded Python initializer cannot establish a unique callback contract by its return annotation alone.

Signature help tracks each input to `zip` and its keyword-only `strict` option. For `min` and `max`, completion offers `key:` for both forms and `default:` only for a single iterable. It also shows the optional arguments of `print` and `str.split`, and accepts iterable inputs for `str.join`. For dictionaries, `get(key)` stays dynamic and `get(key, fallback)` returns the stored value type or the fallback type. Both inputs are positional. A local declaration with the same name keeps its own signature.

In `let n: int = int("ff", base: 16)`, Go to Definition opens the primitive class for the annotation and the prelude function for the call. This distinction also applies to `float`, `bool` and `str`. Signature help shows default values for zero-argument conversions and the optional base for `int`. For `abs`, it shows the native integer or floating-point result when known. A foreign object can return a different type.

Hover and Go to Definition on comparison operators show the corresponding method when available. In `0 < score <= 4`, the editor follows the two comparisons separately, including reflected Python methods. A falsey intermediate result can end the chain, so a mask type is suggested only when every comparison returns that type.

F-string fields support normal expression completion, navigation, signatures and rename. For example, in `f"λ {model.score(x):.2f}"`, `model.score(x)` is code and `:.2f` is formatting text. A rename inside a debug field such as `{loss=}` also changes the displayed expression name.

## Client integration

- Use JSON-RPC framing with UTF-16 positions. Incremental and full changes both work. Open buffers take precedence over disk and watcher notifications. Diagnostics refer to the current buffer version.
- Supply `workspaceFolders` or `rootUri` at initialization. Watch `**/*.{u,ui,py,pyi}`, `**/py.typed`, `**/u.toml`, `**/u.lock`, `**/pyproject.toml` and `**/uv.lock` for creation, changes and deletion. Directory symlinks, build directories, package dependencies and virtual environments are skipped during discovery.
- Also watch `**/.u/installed`, `**/.venv/pyvenv.cfg` and `**/.venv/.ulang-updated`. These notifications invalidate package and environment information without scanning the install directories. Forward them through `workspace/didChangeWatchedFiles`.
- Provide read-only content for the `u` and `python` URI schemes. Request `u/virtualDocument` with `{"uri":"u://stdlib/core/prelude.u"}` to get the source text or `null`. A `u/virtualDocumentChanged` notification identifies a listing to reload.
- Preserve the opaque `data` field on items sent back for resolution. A stale completion, lens or hierarchy item may be rejected after a file edit, reopen or metadata refresh.
- The `u.showReferences` reference lens command takes a file URI, a position and a list of reference locations. Counts exclude the declaration.
- Send `shutdown` followed by `exit`. Unknown methods, malformed JSON and invalid protocol states receive JSON-RPC errors. Invalid framing terminates the stream. Header and payload limits are 8 KiB and 32 MiB.

## Static Python analysis

VS Code pairs this server with its bundled Pyright language server. U parses the U buffer and resolves U declarations, import precedence and lexical scope. Pyright owns Python syntax, annotations, overloads, inheritance, generics and source discovery. The bridge is editor-only. It never supplies types to the U compiler or invokes a Python interpreter.

Other clients can implement the same arrangement. Set `workspaceTrusted` to `true` only for a trusted workspace and `pythonAnalysis` to `"pyright"` in initialization options. Check for `capabilities.experimental.pythonProjection === 1`. After synchronizing a file, request `u/pythonProjection` with `{"uri": "file:///work/main.u", "version": 3}`. The version must match the open buffer. The response is `null` for ineligible files, stale versions, untrusted roots or a file with no mapped Python operations.

The response contains `version`, `interpreter`, `dependencies` (U file URIs), `text` and `links`. Open `text` **in memory only** with a unique Python document URI beside the U file. Never execute it or apply edits from a Python service to U. The interpreter path identifies the environment for package discovery. The VS Code client does not pass it to Pyright as an executable. It searches the environment's package directories directly, keeps analysis processes separate across directories and environments, and forwards open Python buffers within the workspace.

Each link is an array of eight values. All lines and columns are zero-based, columns use UTF-16, and spans have exclusive ends.

```text
[role, U start line, U start column, U end line, U end column,
 generated line, generated start column, generated end column]
```

Use `import`, `binding`, `value`, `member`, `type` and `keyword` links for symbol queries. An `attribute` is a literal attribute name inside a U bridge call such as `python.get`. Complete a member at a `dot`, at a `typeDot` or within the corresponding name. The innermost `slot` supplies the position for signature help. Use exact `import`, `argument`, `keyword`, `member`, `attribute` and `call` spans for applicable Python diagnostics. Ignore synthetic positions, stale versions and definitions pointing into the generated document. The VS Code client converts keyword completions to U syntax and discards Python edits and commands. Re-request after changes to imported U sources or their interfaces.

The projection covers common expressions, bindings, patterns, control flow, calls, U wrappers and unambiguous literal `python.subclass` tables. It follows public results in up to 16 sibling U modules with the same environment. Source and imported source budgets are each 512 KiB and there is a 24,000-link limit. Unsupported constructs remain unknown. Python analysis cannot guarantee runtime behavior.

## Python inspection

Local U modules and static interfaces take precedence over Python. **Live inspection imports code with the user's permissions.** It is disabled until the client explicitly grants workspace trust at initialization. Untrusted workspaces retain static `.ui` support. A trusted client can set `pythonAutoInspect` to `true` to inspect parsed imports from open files automatically.

The server uses `pythonInterpreter` when specified. Otherwise it honors `ULANG_PYTHON_ENV` and prefers a managed U project's `.venv` over the shell's `VIRTUAL_ENV`. A project environment has `.venv/pyvenv.cfg`, a sibling `u.toml` at the project root, and either `pyproject.toml` or `.venv/.ulang-managed`. For other projects the shell environment takes precedence over a discovered `.venv`.

Automatic discovery walks from the file's directory to the nearest enclosing workspace folder. It excludes sibling folders, ancestors above the folder, and linked environments outside the folder. With no workspace folder, a trusted client can discover `.venv` only in the file's directory. The fallback is `python3` on Unix and `python` on Windows. Select an external interpreter explicitly if needed.

Both modes require trust because the selected interpreter starts a subprocess. In the directory containing the U file, the editor looks for a local `pkg-stubs` package, a module or package `.pyi` file, then inline `.py` declarations in a package marked with `py.typed`. For these it starts Python with `-I -S -B` and reads syntax without importing the target or evaluating defaults. It supplements partial stubs with adjacent source declarations. A malformed primary stub reports an error. Other modules use live inspection, including installed packages outside that directory.

A trusted client can use the following `initializationOptions` to select manual inspection. Both `"pyright"` and `"off"` block inspection commands and automatic inspection, including an old `pythonAutoInspect` setting. Omitting `pythonAnalysis` preserves the original protocol for earlier clients.

```json
{
  "workspaceTrusted": true,
  "pythonAnalysis": "inspection",
  "pythonAutoInspect": false,
  "pythonInterpreter": "",
  "pythonInspectionTimeout": 60,
  "pythonDiagnostics": true,
  "callSnippets": true
}
```

These options also work under `workspace/didChangeConfiguration.params.settings`. A settings change can revoke trust. Granting it again requires a new initialization.

A trusted client can request `workspace/executeCommand` with `{"command":"u.python.inspect","arguments":["collections",{"uri":"file:///work/main.u"}]}`. Omitting the module name refreshes imports for the specified file or all open files. Follow-up inspection of referenced submodules is limited to the original source snapshots. Results contain `inspected` and `errors` arrays. Send `$/cancelRequest` with the request ID to cancel.

Request `u/pythonStatus` with `{"uri":"file:///work/main.u"}` to get the interpreter, the automatic mode flag and the `loaded`, `pending`, `failed` and `available` lists. The `declarations` list identifies loaded modules read without importing them. Refresh that status on `u/pythonStatusChanged`. The server also requests semantic token and inlay hint refreshes when supported by the client.

The response includes the open document's `version` and an `imports` array in source order. Each entry contains the exact inspection key in `module` and a zero-based UTF-16 LSP `range` with an exclusive end. The range covers a single `use` statement through its alias. In a group such as `use vision.{layers.Linear as Dense, losses}`, the first range covers only `layers.Linear as Dense` and its module is `vision.layers.Linear`. Nested groups and multiline groups follow the same rule. A recognized `let m = python.importModule("vision")` binding points at the quoted literal.

Repeated bindings have separate sites. Local U imports, static U interfaces, incomplete imports recovered only for completion, pending modules and submodules discovered through attribute access have no contextual action. The array is empty outside a trusted open file. Reading status never schedules work.

For a contextual action, send one returned module with its document URI and version. For example, an action on `Dense` at version 7 sends

```json
{"command":"u.python.inspect","arguments":["vision.layers.Linear",{"uri":"file:///work/main.u","version":7}]}
```

The server checks the version, direct import, working directory, interpreter and pending jobs again before starting the request. If the action is stale or already running, the result contains an empty `inspected` array and an explanation in `errors`. Fetch fresh status before offering another action. Clients can omit the version for explicit module names entered manually. Add `"live":true` to a contextual action only for a module currently in `declarations` and after the user chooses live inspection.

To add dynamically created names to a loaded declaration, send `{"command":"u.python.inspect","arguments":["model",{"uri":"file:///work/main.u","live":true}]}`. This explicitly runs the named module. A failed live import retains the declarations. An ordinary refresh returns to declaration mode. Static lookup follows one level of named relative imports across at most 16 neighboring modules. The worker reads up to 2 MB per source file and 20 MB in total.

Up to two subprocesses inspect modules concurrently using a separate response stream. The timeout is configurable from 1 to 120 seconds. Metadata and failures are cached by working directory, interpreter and module. Changes to local `.py`, `.pyi` or `py.typed` files invalidate affected entries. In manual mode, request a refresh to read them again. Refresh after installing packages as well. The worker bounds entries, class members, overloads, signature and docstring lengths and total output. Truncation is logged.

A qualified annotation such as `np.ndarray` follows the lexical import `use numpy as np`. Parameter hover preserves the annotation before inspection. Once metadata is available, member completion and type navigation also follow nested paths and grouped aliases such as `use pkg.{Row as Record}`.

Live inspection preserves a base method's stub when a subclass reuses the same method and provides no new declaration. A return annotation such as `np.ndarray` can follow an existing module alias in the defining function. If the target package has also been inspected, this supports completion on chained results such as `table.to_numpy().reshape(...)`. Resolving the alias never imports another module.

A Python `tuple[T, ...]` has a known item type and a variable length. Iteration, unpacking and negative indexing preserve that item type. An unambiguous alias such as `import torch as t` in a declaration file can resolve `t.Tensor` against already inspected modules.

A Python class declared with a fixed base such as `tuple[Row, Score]` keeps its own methods while providing slot types for indexing, unpacking and argument spreads. For example, both names in `let (values, indices) = x.topk(2)` can retain their Tensor members. A single explicit tuple result from a native docstring is displayed as an estimate.

If the package declares a tuple result in a sibling module, the editor also follows its verified read-only fields. For example, `x.max(0).values` and `x.topk(2).indices` retain their Tensor methods, and Go to Definition on each field opens its declaration. The result class stays in its own namespace, so `t.max` still names the function. The editor uses an explicitly referenced sibling stub or a module already loaded by the inspected package. It never imports a sibling to discover these fields.

An inspected `typing.NamedTuple` supports constructor snippets, defaults and argument diagnostics. Go to Definition on a keyword opens the field declaration. Given a `Row` with fields `item`, `label` and `score`, `row.item`, `row[0]` and `row[::-1][-1]` share the first field's type. Unpacking uses the declared order. Iteration and a dynamic index retain an item type only when the slots agree. Literal tuple slices preserve the selected slots and drop the record's field names. The same read-only checks used for frozen dataclasses apply to fields on known instances.

For a `typing.TypedDict` called `Batch`, `Batch(item: row)` offers known key labels. The editor suggests keys inside the quotes of `batch["item"]` and `batch.get("item")`. The same key suggestions work in `pop` and `setdefault`, including local aliases of bound methods. Hover shows the declared type and any required, optional or `ReadOnly` qualifier. Go to Definition opens the key's declaration and Go to Type Definition follows the value's type when available. A key named `item` does not create a `batch.item` attribute. Iteration yields string keys. The keys in `for k, v in batch.items()` are strings and the values stay dynamic. A shallow copy retains the declared key types. A lookup with a computed key or a fallback of a different type stays dynamic. Completion follows the non-null value of `get` when known, even though a missing key can return `None`. Key requirements are typing hints and the Python dictionary constructor keeps its dynamic calling convention.

A fixed Python `Callable[[T], R]` annotation gives the corresponding U lambda parameter the type `T` when the call has an unambiguous signature. A callable returned from Python retains its parameter types and result. `Callable[..., R]` preserves only the result. Literal spreads and tuples of known length can supply earlier inputs to a callback. Ambiguous overloads and unknown argument spreads do not assign types to lambda parameters.

In generic Python annotations, `T | None`, `Union[T, None]` and `Optional[T]` all allow a known non-null type to bind `T`. Several possible non-null alternatives leave the argument ambiguous.

For `let score = python.asFunction(run, inputs: ["x"], bind: {"rate": 3})`, the editor exposes only `x` in signature help, snippets and argument hints. Selected inputs are required even when the original callable has defaults. The editor follows literal selections on named U functions, bound methods and named lambdas. Computed selections, invalid input lists and variadic projections remain dynamic.

The server displays `async def` for Python coroutine functions. Calling one creates a coroutine. For example, given `async def fetch() -> Batch`, `let job = api.fetch()` keeps the coroutine type, and `let batch = python.runAsync(job)` gives `batch` the methods of `Batch`. Hover and completion do not start an event loop.

Navigation uses Python source when available and falls back to a virtual listing. Literal method tables in `python.subclass` expose U constructor parameters, bound callbacks and inspected base methods. A dynamic attribute or unannotated result may lack enough information for exact member inference.

With `pythonDiagnostics` enabled, reliable inspected signatures can produce `u-python` warnings for missing, extra, repeated or incorrectly named arguments. Ambiguous overloads and dynamically sized spreads suppress these checks. Quick fixes are limited to direct arguments and are reparsed before use.

Inspected dataclass constructors use the same signature help, keyword completion and snippets as other Python classes. Hover and completion mark frozen fields and getter-only properties as read-only on instances. A `python.readonly-field` warning requires a direct call to a statically imported class, possibly through an unreassigned local instance or alias. Factory return hints, class attributes and writes through a dynamic value do not trigger this warning. Assigning `batch.tags[0]` changes a list item, so it remains distinct from replacing the frozen field `batch.tags`.

## Regression checks

Run the unit suite and framed subprocess tests with the first command. The second command uses the project's Python environment with PyTorch, NumPy, pandas and SciPy. It exercises installed package signatures, operator and tensor chains, nested records with tensor and array fields, source navigation and all three Pocket Transformer files. The final command prints a release-mode latency sample.

```sh
cargo test --locked -p u-lsp
cargo test --locked -p u-lsp --test protocol project_environment -- --ignored --test-threads=1
cargo test --locked --release -p u-lsp --test protocol latency_benchmark -- --ignored --nocapture
```

### Linux latency sample

The table shows median timings in milliseconds on a shared Linux x86-64 cloud host, including stdio and JSON handling. Each of three runs measured three fresh launches through shutdown and nine repetitions of each warm operation. Each cell is the median of the three run medians. The warm file contains Unicode strings. Completion requests all preceding names starting with `value` near the last line. Inlay hints cover the first 100 lines.

| Lines | Other files | Cold launch | Edit + hover | Search | Tokens | Completion | Hints |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 0 | 3.96 | 0.31 | 0.05 | 0.19 | 0.33 | 0.29 |
| 500 | 25 | 5.65 | 1.02 | 0.21 | 0.67 | 1.51 | 0.32 |
| 1000 | 100 | 7.38 | 1.89 | 0.59 | 1.29 | 3.84 | 0.36 |
| 2000 | 250 | 12.97 | 3.79 | 1.35 | 2.56 | 6.66 | 0.41 |

Timings depend on host load and returned item counts. The benchmark prints measurements without hardware-dependent CI thresholds. On a comparable host, investigate cold medians above 25 ms or warm medians above 10 ms at 2,000 lines.
