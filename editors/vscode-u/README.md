# U for Visual Studio Code

Open a `.u` script or `.ui` interface for completions, signatures, diagnostics, navigation and formatting. The extension includes Pyright for Python imports. The default editor setup works offline and never starts Python.

## Getting started

1. Use VS Code 1.85 or later. Follow **Update from Git** below to build and install from a checkout, or install a local `u-language-0.2.4.vsix` with **Extensions → Install from VSIX…**. The VSIX includes Pyright and its standard library stubs. The native tools are separate.
2. Build the matching server and CLI with `cargo build --locked -p u-lsp -p u-cli` at the U repository root, or make compatible binaries available on `PATH`. The server alone needs no CPython development library. The default CLI embeds CPython 3.13 or 3.14.
3. Open a folder you trust. The extension stays inactive in Restricted Mode. In a compiler checkout it looks for `target/debug/u-lsp` and then `target/release/u-lsp`. It prefers the `ulang` beside that server. If you built the CLI separately, it also checks `target/debug/ulang` and `target/release/ulang`. Missing tools fall back to `PATH`.
4. Select **U** in the status bar or run **U: Show Language Tools**. Use **U: Select Language Server Executable** to choose a binary. A changed path restarts the client. **U: Show Language Server Log** and **U: Restart Language Server** are also available if startup fails.

### Update from Git

Start at the root of the U compiler checkout. Select CPython 3.13 or 3.14 for the build and use Node 22 or later. On macOS, if `code` is missing, run **Shell Command: Install 'code' command in PATH** from the VS Code command palette first.

```sh
(
  set -e
  git pull --ff-only
  cargo build --locked -p u-cli -p u-lsp
  cd editors/vscode-u
  npm ci --ignore-scripts
  if command -v vsce >/dev/null 2>&1; then
    vsce package --allow-missing-repository --skip-license
  else
    npx --yes @vscode/vsce@4.1.1 package --allow-missing-repository --skip-license
  fi
  version=$(node -p 'require("./package.json").version')
  code --install-extension "./u-language-$version.vsix" --force
)
```

Run **Developer: Reload Window**. The command above builds the VSIX locally and installs it in the current VS Code profile. To keep an existing profile untouched, stop before the `code` command and install the VSIX in your chosen profile. To rebuild offline after pulling, use an installed `vsce` and add `--offline` to the Cargo and npm commands once the dependencies are cached.

Package tasks need the matching `ulang` CLI and [uv](https://docs.astral.sh/uv/getting-started/installation/) on `PATH` for Python installs. If you see **U · Update u-lsp**, use **U: Select Language Server Executable** to select the rebuilt binary. Older servers still provide U features. They cannot supply Python analysis to this client.

To use tools installed elsewhere, set absolute paths on the machine running the extension. For example, use these workspace settings with your own paths.

```json
{
  "u.languageServer.path": "/absolute/path/to/u-lsp",
  "u.cli.path": "/absolute/path/to/ulang"
}
```

### Working with several folders

One language server serves the window. If several folders contain a built U server, automatic discovery uses `u-lsp` on `PATH`. Set `u.languageServer.path` to choose a particular build. Automatic CLI discovery checks only the folder containing the active file or the folder you choose for the REPL, then uses `PATH`. Discovery skips directories, non-executable files and links that resolve outside the checkout. Set an absolute path to use a trusted build in a shared output directory. An explicit server path selects its neighboring CLI when present. An explicit `u.cli.path` takes priority.

Open a U file in the intended folder before inspecting Python. Tasks, inspection and file-based REPL launches require the active file to resolve inside a trusted workspace folder. Switching files or removing a folder during a save or picker cancels the pending launch. A new edit during project discovery cancels a saved-file command. Save the current version and rerun it. Delayed inspection notices stay with the editor version that requested them.

Open the folder containing `u.toml` for project commands. If you open only `src` and the nearest manifest belongs to its parent, the extension asks you to open that parent before it starts a project task, a selection or the REPL. This avoids running a larger test suite by accident. The project directory and the resolved manifest must both be inside an open workspace folder. Review the project and its dependencies before running code.

To work on a separate loose script, open it in its own trusted window. **Run Active File**, **Check Project** and **Run Tests** target that single file. A loose file can use a project manifest in its own directory. Open the full project folder for an enclosing manifest or project-wide tests.

## Editing U

Use camelCase for U functions, methods and local names. Keep the names exported by Python and native libraries. For example, a Python call to `most_common` keeps its underscore.

```u
let rows = [" Red ", "Blue"]
let labels = rows.iter().map(str::toTrimmed).map(str::toLowercase).collect()
assert(labels == ["red", "blue"])

let counts: Dict<str, int> = {}
let firstCount = Dict::getOrInsert(&counts, "red", 1)
assert(counts.getOrInsert("red", 2) == firstCount)
```

Type `str::` to browse methods you can pass to `map`. In a qualified call, signature help includes the receiver as the first argument. Pass `&counts` to change the original dictionary. In `counts.getOrInsert(...)` the receiver is already bound. Older spellings such as `get_or_insert` still resolve to the same declaration. Completions show `getOrInsert`.

In a `.u` file, type a snippet prefix, choose its suggestion and use **Tab** to edit the placeholders.

| Prefix | Starter code |
| --- | --- |
| `udoc`, `udocmod`, `udocsee` | A declaration's documentation, a module summary or a link to a related declaration |
| `ufn`, `uparams`, `uvariadic` | A default argument, positional and keyword-only parameters, or typed `*values` and `**weights` |
| `uufcs`, `uoption` | A qualified method call with an explicit receiver, or an `Option::Some` value and `unwrapOr` |
| `uswap` | Declare two values and swap them. Press **Tab** to edit `left`, `right` and their initial values. Both lines use the same names. |
| `uforpair`, `ulist`, `udict` | A pair loop, a filtered list or a dictionary comprehension |
| `ugen`, `ulabels` | A generator expression followed by `.collect()`, or a chain using `str::toTrimmed` and `str::toLowercase` |
| `ustream` | Filter empty text rows, parse the rest with `map`, and take one batch with `next` |
| `ugenfn`, `uyieldfrom` | A typed generator function that yields pairs, or one that consumes two arrays in order |
| `utext`, `uraw` | A multiline metric report or a raw regular expression with an interpolated metric name |
| `ufmt` | A formatted progress line with an expression name and a fixed-precision value, such as `epoch=1 loss=0.1250` |
| `uwith`, `uwithgroup` | One Python context manager or a group that unpacks the second entry value |
| `utry` | Typed exception handlers with `raise` and `finally` |

Try `ugenfn` and append `print(samples(3).collect())`. Each step of the iterator runs up to the next `yield i, i * i`, producing one pair. The output is `[(0, 0), (1, 1), (2, 4)]`. The `uyieldfrom` snippet uses `yield from` to pass through each element of the first array before starting the second. Edit the first element type to update both arrays and the `Iterator` result.

Inside a `fn*` body, highlighting recognizes `yield` at the start of a statement, including bare `yield` for a unit value. Ordinary functions can still use names such as `fn yield(x: int) -> int: x` and `from`. For example, `yield yield(2)` emits the result of calling that function. The editor also recognizes a call on a continuation line after an operator, and in the `else` branch of a nested ordinary function.

In `with (first() as x, second(x) as (y, z)) { … }`, the comma after `x` starts a new manager. Parenthesize the pattern `(y, z)` to unpack one manager's entry value. The `uwithgroup` example uses Python's standard library and prints `train 48`.

Highlighting distinguishes conversion calls such as `int(text, base: 16)` from type annotations such as `count: int`. In `left, right = right, left`, the first two names refer to existing variables. Use `let left, right = 1, 2` to declare them.

Labels and members such as `run(try: 1)` and `model.class` have their own highlighting. The grammar distinguishes qualified calls from slice steps such as `rows[start::step]`. It also recognizes membership tests, floor division (`//`), bitwise operators, numeric separators such as `1_000` and nested expressions in formatted strings. Single and double quotes work in ordinary and triple-quoted strings. Use `r` to preserve backslashes or `f` for interpolation. Prefixes are case-insensitive. Combine them as `rf` or `fr` to interpolate values inside raw strings.

- Complete a name after `.` or `::`, or invoke **Trigger Suggest**. Function and method completions can insert a call with tab stops. Use **Tab** to move between placeholders. Set `u.completion.callSnippets` to `false` to insert names only.
- Use **Trigger Parameter Hints** inside a call. Signature help tracks positional and named arguments, overloads and parameter documentation where available. Hover names and look at inlay hints to follow inferred types.
- **Go to Definition**, **Go to Declaration**, **Go to Type Definition** and **Go to Implementations** follow lexical bindings, imported exports, class members and interface relationships. Core declarations open in read-only virtual documents.
- Use **Find All References**, the reference counts above declarations, **Call Hierarchy**, **Type Hierarchy**, Outline, and workspace symbol search. Calls are identified from expressions, including recursive and nested calls.
- **Rename Symbol** checks the selected declaration, references, spelling, scope and file writability. It refuses ambiguous member access, unresolved or reserved names, name capture, read-only documents and links to external contracts. Rename a local `as` alias to keep its import path intact.
- Semantic highlighting, inlay hints, folding, selection ranges, document links and syntax-checked quick fixes share the server's source index. Formatting honors tab settings and confines edits to the requested region. The formatter preserves string contents, including embedded line endings.
- Open buffers take precedence over disk. Changes to imported sources or interfaces refresh dependent diagnostics. The project index skips build output, package dependencies, virtual environments and directory symlinks.

### Writing API documentation

Use `udocmod` at the top of a file for a `##!` module summary. Insert `udoc` immediately above a public declaration or its first decorator. Tab through the summary, the fenced U example and the `@effect` list. Use a line containing only `##` between paragraphs. A blank source line ends the block.

Add `udocsee` on the next line of the block to link related declarations by name. For example, `## @see distance, midpoint` links two items in the same module. Hover over a name in `@see` or `@alias` and use **Go to Definition** to follow it. This also works inside read-only library sources. Try `## @see Option.unwrapOr` to see how to supply a fallback value.

Run `ulang doc --std` for the offline reference. Search for `Dict.get` to see both overloads. Search for `Dict::get` to include the receiver in each signature.

From the package root, run `ulang doc --check` to check summaries, links and fences without running examples. Run `ulang doc --test` only for trusted code. Each fenced U example runs in a separate process, so include any imports it needs.

## Commands

| Command | Behavior |
| --- | --- |
| **U: Start REPL** | Opens a fresh interactive `ulang repl` in the integrated terminal. No file is saved or run. |
| **U: Run Selection** | Checks and runs a single selection in a fresh process without saving. Shows the last expression in **Output → U Selection**. |
| **U: Run Active File** | Saves the active `.u` file and runs `ulang run <file>` in a VS Code task. The play icon opens the same task. |
| **U: Check Project** | Runs `ulang check --short` for the nearest project with `u.toml` or checks the standalone file. Select a diagnostic in **Problems** to jump to its source. |
| **U: Show Project Info** | Runs `ulang info <file>` to show the project root, entry, dependencies and CLI Python environment. It leaves unsaved edits alone and never starts Python. |
| **U: Open Project Manifest** | Opens the nearest trusted `u.toml` for the active U file. |
| **U: Add U Dependency** | Choose a registry package, a local workspace folder or a trusted Git repository. Choose `dependencies` or `dev-dependencies` before applying the change. |
| **U: Remove U Dependency** | Enter the local name and choose its section in `u.toml`. |
| **U: Add Python Package** | Enter one trusted Python distribution, optionally with extras and a version constraint such as `requests[socks]>=2.32`. |
| **U: Remove Python Package** | Enter one Python distribution name to remove from the project. |
| **U: Sync Packages** | Confirm `ulang sync` to resolve and install the project's dependencies. |
| **U: Run Tests** | Runs `ulang test` for the nearest project or tests the active standalone file. |
| **U: Refresh Python Imports** | Restarts static analysis and rediscovers packages. In inspection mode this requests an inspection instead. |
| **U: Inspect Python Module** | Available in inspection mode. May run Python. Leave the name blank to inspect the active U file's imports. |
| **U: Cancel Python Inspections** | Cancels all pending manual inspections. Use the progress notification to cancel a single request. |
| **U: Generate Python Interface** | Reads local declarations or imports a trusted Python module. Preview the result or create a new checked `.ui` file. |
| **U: Export Python Type Stub** | Checks the active U module and prints its public Python types or creates a new `.pyi` beside it. |

Run Active File, Check Project and Run Tests save the active file first and use the remaining files on disk. Save other modified project files before running project commands. Task output appears in the integrated terminal. Rerun **U: Check Project** after fixing errors to clear its saved-file diagnostics. A custom VS Code task running `ulang check --short` can use `"problemMatcher": "$u-check"`.

The editor also offers **U: Refresh Python Imports**, **U: Select Python Interpreter** and **U: Configure Python IntelliSense**. Interpreter and server choices made with the picker are saved in workspace settings. For a loose file they apply only to the current window.

## Manage project packages

Open a trusted folder containing `u.toml`. Start from a U file or the manifest and use **U → Project packages** in the status bar. Save edited manifests and lock files first. The integrated terminal shows the CLI output. Review the dependency sources before proceeding. Package operations can access the network and run build code. A generated U environment can lose packages outside the dependency set during sync. U preserves unrelated packages in a pre-existing virtual environment by default.

For a new project in an existing directory, run `ulang init --bare` there first. To try a Python package with just a script, run `ulang run --with torch demo.u`. Python package operations need `uv` on the extension host's `PATH` or its executable path in `ULANG_UV`.

**U dependencies.** Type `[` in `u.toml` or use **Trigger Suggest** for sections, supported keys and dependency templates. Hover a key for its meaning. The editor keeps your TOML extension and language mode. `ulang` validates the manifest. Applications use `src/main.u` and libraries use `src/lib.u`. For example, if a sibling library lives at `../my-utils`, add the following entry and import it with `use my_utils`.

```toml
[dependencies]
my-utils = { path = "../my-utils" }
```

The registry prompt accepts a name such as `math` or a requirement such as `math@^1`. The folder picker accepts a package inside an open trusted workspace folder. The Git prompt accepts HTTPS and SSH addresses without embedded credentials. Specify a particular `tag`, `branch`, `rev` or package alias in the manifest, then run **U: Sync Packages**. Commit `u.toml` and `u.lock` for reproducible U dependencies.

**U workspaces.** In a repository with several U packages, choose the `[workspace]` completion in the root `u.toml`. The template includes `members = ["packages/*"]`. Adjust the paths relative to the root manifest. The optional `exclude = []` completion lets you omit individual packages.

**Python packages.** For `use torch`, run **U: Add Python Package** and type `torch`. The prompt accepts requirements such as `numpy@^2.0`, `requests[socks]@~2.32.0` and `httpx>=0.28`. If the project already declares PyTorch, use **U: Sync Packages**. The same actions appear under **Quick Fix** on unresolved imports. Enter the distribution you trust yourself. An import such as `sklearn` belongs to the distribution `scikit-learn`, so diagnostics never supply an installation argument. For advanced sources, groups or index settings, use the CLI.

Python packages use the project's `.venv`, with `pyproject.toml` and `uv.lock` beside `u.toml`. Commit the two metadata files and keep the virtual environment local. A successful task refreshes language services and preserves your explicit interpreter choice. To use the new environment, choose **U: Select Python Interpreter → Automatic** or select `.venv/bin/python` on macOS and Linux, or `.venv\Scripts\python.exe` on Windows.

## Run a selection

Select a self-contained block in a `.u` file inside a trusted workspace folder. Choose **U: Run Selection** from the context menu or Command Palette. For example, select both lines below, including the declaration.

```u
let values = [6, 7]
values[0] * values[1]
```

**Output → U Selection** shows `42`. A trailing semicolon suppresses the last value. Include any imports you need. Each run starts fresh in the file’s directory and checks the whole selection before executing any statement. Unsaved changes in the selection are included. The editor sends just those lines to `ulang run --echo --stdin-filename <file> -` through standard input, with padding to preserve line numbers. An empty selection never runs the file.

Cancel from the progress notification. The output channel keeps up to 512 KiB each of standard output and diagnostics for the current run. Use **U: Start REPL** to keep bindings between submissions.

## Explore U interactively

Choose **U: Start REPL** in a trusted window. An active U file sets the working directory for sibling imports. Otherwise the command uses the workspace folder or asks which folder to use. A selected Python virtual environment applies to the new session. The terminal launches the CLI directly and closes when you quit.

```text
u> let xs = [1, 2, 3]
u> :type sum(xs)
int
u> sum(x * x for x in xs)
14
u> :quit
```

The session keeps bindings and imports until you reset it. Use `:help` for commands, `:cancel` to discard unfinished input and `:reset` to clear U state. Restart the REPL for a fresh Python interpreter. Only enter imports for code you trust.

## Python IntelliSense

### Static analysis with Pyright

The default is `"u.python.analysis": "pyright"`. No Python extension, running interpreter, generated stub or extra server installation is required. Run **U: Select Python Interpreter** to pick the environment that contains your libraries. Look for **U · Pyright** in the status bar. The first request for a large package can take a few seconds.

The picker offers the current Python extension selection when that extension is already active. It also recognizes an absolute path or a workspace-relative `${workspaceFolder}` path in `python.defaultInterpreterPath`. Choosing a path sets U's interpreter and leaves the Python extension's selection alone.

With **Automatic**, a project `.venv` beside `u.toml` and `pyproject.toml` or marked as U-managed takes priority over an unrelated `VIRTUAL_ENV` inherited by VS Code. Explicit selections and the `ULANG_PYTHON_ENV` directory override automatic discovery. For other projects the search uses `VIRTUAL_ENV`, then the nearest `.venv` within the workspace, then `python3` on `PATH` (`python` on Windows). Hover the U status bar item to check which interpreter was chosen.

```u
use pathlib.Path

let file = Path("checkpoints") / "model.pt"
print(file.suffix)
```

Hover `file`, complete a member after `file.`, or use **Go to Type Definition**. Enable VS Code's inlay hints to see inferred types at bindings. For a Python keyword parameter such as `scale`, completion inserts U's `scale: ` syntax. Parameter hints display the original Python signature. Definition navigation opens the real `.py` or `.pyi` when available.

The native server resolves U names and creates a temporary description of Python-dependent expressions in memory. Pyright reads the Python source and stubs, resolves overloads and generics, and infers results. The extension maps answers to the current U file. Unsaved local Python documents and sibling U helpers participate. No generated Python file is written or executed. U modules and checked `.ui` files take precedence. Only Pyright handles Python syntax in this mode.

For example, install PyTorch in the selected environment and open a U file containing this code.

```u
use torch

fn batch() -> (any, any) {
    (torch.tensor([1.0, 2.0]), torch.tensor([0.0, 1.0]))
}

let (x, target) = batch()
let loss = (x - target).square().mean()
print(loss.item())
```

Hover `x`, `target` or `loss` to see `Tensor`. Type `loss.` on a new line to browse its methods. Go to Definition on `square` opens PyTorch's own declaration when available. The editor also follows Python parameters into U lambdas and values through common U helpers such as `python.keep`, `python.item` and `python.withContext`.

**U: Refresh Python Imports** picks up changes to installed packages. The editor searches beside the U script first, then in the nearest U project's `src` directory. It looks for conventional `site-packages` and `dist-packages` directories near the selected executable and honors `python.analysis.extraPaths`. For an editable installation with a custom import hook, add its source directory to those paths. It never activates the environment or runs startup hooks.

**U · Pyright** in Problems identifies Python diagnostics. An unresolved import names the selected interpreter and offers quick fixes to select an environment, refresh imports or manage project packages. Argument type mismatches and possible missing values are advisory. Turn off `u.python.diagnostics` to hide these while retaining completions. U checking and runtime behavior are unchanged. Unknown or dynamically generated APIs can still yield `Any`. For example, some PyTorch modules expose a typed layer and an untyped call result. Pyright cannot tell you the runtime shape or contents of a tensor.

When you know the return type of a dynamic call, put it on the U binding. With `use torch`, writing `let scores: torch.Tensor = model(x)` restores tensor completions and signatures downstream. U also checks the class at runtime. Check shape, device and dtype separately.

Choose **U: Configure Python IntelliSense → Off** to keep only U and interface information. The extension never switches from static analysis to live inspection on a failed lookup. A pre-existing `u.python.autoInspectImports` setting takes effect only in `inspection` mode.

### Optional inspection

**Inspection can execute Python code.** The selected interpreter runs in a child process. A live import can execute initialization code from your environment or source directory. Only inspect code and interpreters you trust. Opening the interpreter picker and checking status never launch Python.

1. Run **U: Select Python Interpreter** and choose a virtual environment or browse for a Python executable. **Automatic** uses the same environment discovery as Pyright. Another folder's environment is available through an explicit choice.
2. Choose **U: Configure Python IntelliSense → Manual inspection**. Put the cursor on a resolved Python import and open **Quick Fix**. Choose **Inspect … (may run Python)**, or use **U: Inspect Python Module** and enter a dotted name. Leaving the name blank is equivalent to **U: Refresh Python Imports** for the active file.
3. Hover **U** in the status bar to see the interpreter, inspection mode, pending, loaded, failed and uninspected imports. Click it to refresh a single module or change settings. Use the progress notification or **U: Cancel Python Inspections** to stop manual requests. Cancellation cannot undo code that has already run.
4. For a trusted workspace, **U: Configure Python IntelliSense** can enable automatic inspection of imports in open U files. Return to **Manual inspection** to stop new automatic imports. Changing Python settings takes effect without restarting VS Code.

For `use torch.nn.{Linear as Dense, ReLU}`, invoke **Quick Fix** on `Linear` or `Dense` to inspect just `torch.nn.Linear`. The same action works on a member of a multiline group. Select both members on one line to see both choices. Inspected members offer **Refresh** individually. In a recognized dynamic import such as `let m = python.importModule("math")`, put the cursor on the quoted module name. If the file changes after you open a quick fix, reopen it to use the latest import.

These settings show the defaults. The inspection timeout is per module and accepts 1–120 seconds.

```json
{
  "u.python.analysis": "pyright",
  "u.python.autoInspectImports": false,
  "u.python.interpreter": "",
  "u.python.inspectionTimeout": 60,
  "u.python.diagnostics": true,
  "u.completion.callSnippets": true
}
```

A selected virtual environment is passed to run, check, test and REPL tasks via `ULANG_PYTHON_ENV` and `VIRTUAL_ENV`. Package tasks always target the project. Changing the inspection interpreter leaves the CLI's embedded Python version unchanged. **U: Show Project Info** reports the CLI environment for the active file. The extension sets `ULANG_WORKSPACE_ROOT` for these CLI processes to give automatic `.venv` discovery the same boundary as IntelliSense. For a loose script that boundary is the script's directory. A regular shell without this variable retains the CLI's normal ancestor and working-directory search. Use `ulang python-info` there to check its environment.

### Local Python declarations in inspection mode

U modules and explicit `.ui` interfaces take priority. For a Python import such as `use tools.model`, inspection looks for typing files relative to the U file.

1. A stub package such as `tools-stubs/model.pyi`.
2. A local stub such as `tools/model/__init__.pyi` or `tools/model.pyi`.
3. Inline declarations in `tools/model/__init__.py` or `tools/model.py` if the package contains `py.typed`.

The editor parses these declarations in an isolated interpreter without importing the target module. They appear under **Local declarations** in the **U** status menu. Without a matching typing file, inspection imports the module. Manual mode waits for a request in either case.

For a trusted package with missing dynamic members, use **Inspect … live (runs Python)** on the `use` line or choose the live action in the **U** menu. This imports just the selected module and adds runtime members while keeping its declarations. A normal refresh prefers the typing file again.

Save changes to local `.py`, `.pyi` and `py.typed` files. Changes in the workspace invalidate affected metadata. In manual mode, use **U: Refresh Python Imports** to load it again.

### Try your own module

Save this as `scoreboard.py` alongside a U file. The return annotation tells the editor which members are available on the result of `team()`. The parameter documentation describes `scale` in signature help.

```python
class Team:
    def score(self, value: int, *, scale: int = 1) -> int:
        """Calculate a scaled score.

        Args:
            value: Input quantity.
            scale: Scale factor.
        """
        return value * scale

def team() -> Team:
    return Team()
```

```u
use scoreboard as s

let home = s.team()
print(home.score(2, scale: 3))
print(s.team().score(4))
```

In Pyright mode, try completing a member after `home.` or `s.team().`. Use **Go to Definition** to open Python source. In manual inspection mode, inspect `scoreboard` first. Inspection can also provide read-only virtual listings for many native objects.

### Installed libraries

```u
use math
use collections as c

let magnitude = math.sqrt(81.0)
let totals = c.Counter(["red", "blue", "red"])
print(totals.most_common(1))
```

With PyTorch and NumPy in your selected environment, try completing the names after `t.nn.`, `x.` and `array.`.

```u
use torch as t
use numpy as np

let x = t.tensor([1.0, 2.0], dtype: t.float32)
let layer = t.nn.Linear(2, 1)
let array = np.array([1.0, 2.0])
print(x.sum())
print(layer(x))
print(array.shape)
```

In inspection mode, the server uses the selected interpreter's metadata for functions, classes, inherited methods, descriptors and callable instances. Native extensions and dynamically generated attributes can have incomplete signatures. Unknown types remain permissive. A docstring or annotation can suggest a result type without guaranteeing the runtime value.

The server caches inspection results per interpreter, source directory and module. After changing installed packages or a dependency outside the workspace, use **U: Refresh Python Imports**. After a slow or failed inspection, check the interpreter, the timeout and **U: Show Language Server Log**.

### Generate an optional static interface

Save changes to local Python files. Open a `.u` script in a trusted folder and run **U: Generate Python Interface**. Choose how to obtain the declarations, then enter a dotted module name.

- **Read local declarations** uses `ulang python-stub --static`. For `tools.model`, an isolated interpreter looks under `tools-stubs` and then `tools` in the script's directory. It reads `.pyi` or `.py` syntax without importing the module, including for Python sources without a `py.typed` marker. Missing or invalid input stops generation. It never retries with a live import.
- **Import a trusted module** runs Python initialization code for the selected module, including during preview. Use this to inspect installed libraries such as `torch.nn` or dynamic members. Only import code you trust.

Both modes honor `u.python.interpreter` and `u.python.inspectionTimeout`. Choose **Print interface in the terminal** to preview the declarations. **Create** writes a new interface at the module path, such as `collections.ui` or `torch/nn.ui`, and opens it for review. Existing files and links are preserved. Keep the interface alongside the importing code to provide checking and editor support without enabling automatic Python inspection.

To preview or save the same declarations from the command line, run one of these commands in the script's directory.

```sh
ulang python-stub --static tools.model
ulang python-stub --static tools.model -o tools/model.ui
ulang python-stub collections
ulang python-stub collections -o collections.ui
ulang python-stub collections --interpreter /absolute/path/to/python
```

Review generated declarations before sharing them. The generator preserves recognized annotations, positional-only `/` and keyword-only `*` markers, optional defaults as `= ...` and variadic arguments. A class constructor appears as `fn init` in the interface. Navigation from a Python `Class.__init__(instance, …)` call follows that declaration. Uncertain types use `any`. Opaque callables allow `*args` and `**kwargs`. Names that cannot be written as U identifiers are omitted. A metadata limit or an invalid module path stops generation. Regenerate or update the file after upgrading a library.

### Export types for Python callers

Open a `.u` file in a trusted folder. Choose **U: Export Python Type Stub** from the Command Palette or the editor context menu. This uses `ulang export-pyi`, which checks the U module and its dependencies without running U initializers or importing Python packages. It also works with the standalone CLI.

Choose **Print Python stub in the terminal** to inspect the result, or **Create a .pyi file** to write it beside the active source. Enter the single Python name you will use with `ulang.imports`. For example, if you map `local_model` to `model.u`, enter `local_model`. Existing files and links are preserved. A successful export opens the new stub for review.

Both choices save pending edits to the active source after you confirm. Save changes in other modules first. To reproduce the preview and creation in the source directory, run the following commands.

```sh
ulang export-pyi model.u
ulang export-pyi model.u -o local_model.pyi
```

Your Python type checker uses the `.pyi` file. At runtime the Python program still needs the U package and the original U sources. Regenerate the stub under a fresh name when the public API changes and review it before replacing the old copy.

## Verification and packaging

Build the matching binaries at the repository root. Use Node 22 or later for the extension tests and the current VS Code packaging tool.

```sh
cargo build --locked -p u-lsp -p u-cli
cargo test --locked -p u-lsp
cd editors/vscode-u
npm ci --ignore-scripts
npm test
npm run test:pyright
npm run test:snippets
npm run test:host
```

`npm run test:pyright` connects the real U and Pyright servers over stdio. Set `ULANG_PYTHON_TEST_ENV` to the absolute path of a virtual environment with PyTorch and NumPy to run scientific checks here and in `npm run test:host`. The remaining Pyright cases use temporary sources, type stubs and a marker that detects accidental Python execution.

`npm run test:snippets` checks the default text of every starter snippet with the built CLI. The host test requires a graphical desktop and either `code` on `PATH` or `VSCODE_BIN` pointing at the official launcher. Override `U_LSP` and `U_CLI` for other build directories. Set `U_TEST_VERBOSE=1` for detailed logs.

To check highlighting across lines with the real TextMate tokenizer, use the optional `npm run test:textmate`. It needs `vscode-textmate` and `vscode-oniguruma` on the Node module search path. The tests ran with versions 9.4.1 and 1.7.0 respectively. For a VS Code installation with unpacked dependencies, point `NODE_PATH` at its dependency directory.

```sh
NODE_PATH="/path/to/VSCode/resources/app/node_modules" npm run test:textmate
```

If the installation stores its dependencies in `resources/app/node_modules.asar`, use a trusted ASAR reader to copy the two package directories to a separate local folder. Include `vscode-oniguruma/release/onig.wasm` from `node_modules.asar.unpacked` at the same relative path. Set `NODE_PATH` to the folder containing both packages. This check runs in Node without opening an editor. The regular `npm test` and VSIX packaging steps have no dependency on these optional libraries.

The host opens a disposable Extension Development Host with a separate profile and extensions directory. Verify the printed temporary test folder, then select **Trust** for that folder only within 90 seconds. The checks cover the following workflows.

- Workspace trust, activation, virtual documents, settings, server restart and shutdown.
- Qualified and bound method completions, receiver signatures, legacy spellings and navigation through iterator chains.
- Static Python completions, named arguments, definitions, hover, hints, diagnostics and unsaved Python and U dependencies.
- Manual inspection and cancellation, grouped import quick fixes, stale results after switching files, local declarations, file invalidation, live Python members and parameter documentation.
- Raw string, grouped `with` and generator function snippet execution, unsaved selections with sibling imports and error locations, REPL startup and exit, CLI tasks, Problems locations and cleanup.
- Live and static interface generation, refusal to import after a static failure, Python type stub export and overwrite protection.

For interactive development, open the extension folder and launch **Run U VS Code Extension** if the checkout includes its launch configuration. Otherwise run `code --extensionDevelopmentPath="$PWD"` from that folder. To build a local VSIX with `@vscode/vsce`, run the following in `editors/vscode-u`.

```sh
vsce package --allow-missing-repository --skip-license
```

To test the packaged client, extract the VSIX in a fresh temporary directory and set `U_EXTENSION_PATH` to its `extension` directory before running `npm run test:host`. The package excludes tests, sample U files and local editor settings.
