# U

U is a gradually typed language for writing data pipelines and models. Run a `.u` file, work in the REPL or import U functions into Python. The Rust runtime checks a program before it executes, runs eligible numeric code on a bytecode VM and calls scientific libraries through CPython.

```u
fn batchEnergy(batch: [int]) -> int {
    batch.iter().map(|sample| sample ** 2).sum()
}

let samples = [1, 2, 3, 4, 5]
for step, row in samples.batched(3).enumerate(start: 1) {
    let energy = row.batchEnergy()
    print(f"batch={step:02} samples={row.len()} energy={energy}")
}
```

```text
batch=01 samples=3 energy=14
batch=02 samples=2 energy=41
```

A visible function can take its first argument from the left of a dot. Here `row.batchEnergy()` calls `batchEnergy(row)`. Pass a method as a function with `::`, as in `words.iter().map(str::len).collect()`. See [calls and method chains](docs/grammar.md#method-calls-and-qualified-functions).

- Browse the [API reference](docs/documentation.md) offline with `ulang doc --std --open`.
- See the [naming guide](docs/naming.md) to find out what a call changes, copies or shares.
- Use the [package guide](docs/packages.md) for Cargo-style projects, PyPI libraries and shared caches.
- For an existing project, follow the [0.2 upgrade guide](docs/upgrading.md).

## Build and run

Use stable Rust with edition 2024 support, a C linker and CPython 3.13 or 3.14 with its development library. These commands use a POSIX shell. An existing matching virtual environment also works.

```sh
python3 -m venv .venv
. .venv/bin/activate
export PYO3_PYTHON="$VIRTUAL_ENV/bin/python"
cargo build --locked --release -p u-cli -p u-lsp
export PATH="$PWD/target/release:$PATH"
ulang python-info
ulang run --echo -c 'sum(i ** 2 for i in range(5))'
ulang run examples/python-local/main.u
ulang repl
```

The inline program prints `30`. The [local module](examples/python-local/main.u) calls a Python function with a U callback and prints `(average, 2)`. In the REPL, try `:type [i * i for i in range(3)]` and leave with `:quit`. The [SQLite example](examples/python-stdlib/main.u) registers a U function with a database and encodes the query result as JSON. These examples need only the Python standard library.

To keep `ulang` and `u-lsp` on your normal Cargo path across terminal sessions, run these commands from the checkout with the same Python selected. Repeat them after `git pull --ff-only` to update the installed tools.

```sh
cargo install --locked --path crates/u-cli
cargo install --locked --path crates/u-lsp
```

On Linux and macOS, a native build with shared CPython records its library directory in `ulang`. This lets a CLI built with a user-local interpreter start in a fresh shell. Keep that interpreter installed. Rebuild after moving or replacing it. When distributing a binary with your own library search paths, set `ULANG_PYTHON_RPATH=0` at build time.

To build without Python, run the standalone executable directly. The server builds independently with `cargo build --locked -p u-lsp`.

```sh
cargo build --locked -p u-cli --no-default-features --target-dir target/standalone
target/standalone/debug/ulang run -c 'print(42)'
```

## Start a project and add packages

Use `ulang new` for an application, `ulang new --lib` for a library, or `ulang init` in an existing directory. Install [uv](https://docs.astral.sh/uv/getting-started/installation/) for Python dependencies. U uses the CPython version linked into your CLI.

```sh
ulang new lab
cd lab
ulang add numpy
ulang run -c 'use numpy as np; print(np.array([19, 23]).sum().item())'
ulang test
ulang doctor
```

The example prints `42`. Your application starts in `src/main.u`. Libraries export from `src/lib.u`. Commit `u.toml`, `u.lock` and the sources. With Python dependencies, commit `pyproject.toml` and `uv.lock` too. After a Git pull, run `ulang sync --locked`. The CLI and editor discover the project environment automatically.

| Task | Command |
| --- | --- |
| Add a PyPI package or pin a release | `ulang add numpy` or `ulang add numpy@2.3.1` |
| Add a local U library | `ulang add --path ../vector-tools` |
| Add a versioned U library from a directory registry | `ulang add --native vector-tools@^1 --registry ../registry` |
| Try a Python library for one invocation | `ulang run --with rich -c 'use rich; rich.print("hello")'` |
| Inspect the graph and check for updates | `ulang tree` and `ulang outdated` |
| Cache locked packages before going offline | `ulang fetch` then `ulang sync --locked --offline` |
| Find the shared caches | `ulang cache dir` and `ulang cache --native dir` |
| Test every member of a [workspace](docs/workspaces.md) | `ulang --workspace test` |

See [Python packages](docs/python-packages.md) for ML indexes, groups and extras, and [U archives](docs/u-archives.md) for Git sources and local publishing.

## Use PyTorch from U

In your own project, use `ulang add torch`. To select CPU wheels on Linux, use `ulang add torch --torch-cpu`. This keeps other packages on their usual indexes.

To run the repository examples, start in the checkout with its development environment activated. On Linux, the following commands select CPU builds. See [PyTorch setup](examples/python-pytorch/README.md#set-up-pytorch) for other platforms.

```sh
python -m pip install -r examples/python-scientific/requirements.txt
python -m pip install --index-url https://download.pytorch.org/whl/cpu -r examples/python-pytorch/requirements.txt
ulang run examples/python-ai/main.u
```

The [Pocket Transformer](examples/python-ai/README.md) learns which object is in a named pocket. U defines the model, creates its training data and runs optimization. In a seeded CPU run it answered all 48 held-out questions correctly. Save the weights, change the question, or export a graph that runs in plain PyTorch. Use fresh output paths.

```sh
ulang run examples/python-ai/main.u -- --save target/pockets.pt
ulang run examples/python-ai/main.u -- --load target/pockets.pt --ask gold
ulang run examples/python-ai/main.u -- --load target/pockets.pt --export target/pockets.pt2
```

Other examples use the same language features for indexing, callbacks, classes and operator dispatch.

| Try | What to look for |
| --- | --- |
| [Train a regression model](examples/python-pytorch/train.u) | A U data source paired with PyTorch autograd |
| [Inspect per-sample gradients](examples/python-pytorch/transforms.u) | PyTorch `vmap`, `grad`, `jacrev` and Hessian-vector products checked against exact formulas |
| [Compile a custom layer](examples/python-pytorch/README.md#compile-and-train-the-model) | U methods on a Python subclass, FX tracing and full-graph training in PyTorch |
| [Pack a token stream](examples/python-host/README.md#pack-a-token-stream) | A lazy `fn*` generator emits fixed-width token IDs and padding masks to Python |
| [Share NumPy and PyTorch storage](examples/python-pytorch/README.md#share-arrays-without-copying) | Strided CPU tensors, read-only score views and a gradient check over shared data |
| [Analyze a table](examples/python-scientific/main.u) | NumPy, pandas and a U callback in SciPy |
| [Draw a digit](examples/python-pytorch/mnist-web/index.html) | An offline [MNIST classifier](examples/python-pytorch/README.md#train-and-evaluate-mnist) with a layer viewer. Its bundled weights recognized 9,953 of 10,000 held-out digits. |

## Call U from Python

Install the local package with `python -m pip install .`, or `python -m pip install ".[ipython]"` for notebook support. U receives the original Python tensor, so differentiating the result updates the same computation graph.

```python
import torch
import ulang

source = "use torch\npub fn energy(x: torch.Tensor) -> torch.Tensor: (x ** 2).sum()"
with ulang.compile(source) as model:
    samples = torch.tensor([2.0, 3.0], requires_grad=True)
    model.energy(samples).backward()
    assert samples.grad.tolist() == [4.0, 6.0]
```

Use `ulang.load(path)` for a file, `ulang.imports(...)` for scoped Python imports, or `%load_ext ulang` followed by `%%u model` in a new IPython cell. The [Python guide](crates/u-python-ext/README.md) covers module ownership and errors. Keep the owner open on its loading thread while callbacks are in use.

Run `python examples/python-host/route.py` to try a PyTorch `DataLoader` with a U batching function. Add `--workers 2` to [load U in two persistent workers](examples/python-host/README.md#spawn-data-workers). The [ticket router notebook](examples/python-host/route.ipynb) compares masked batching with an unpadded reference and checks gradients.

## Edit and check

The [VS Code extension](editors/vscode-u/README.md#python-intellisense) pairs `u-lsp` with a bundled Pyright language server. Open a trusted project and choose **U: Select Python Interpreter** to point it at your environment. Pyright can follow a tensor through U bindings, calls, indexing and helper functions, show signatures, and open the corresponding Python source or stub. Editing runs no Python code in the default mode.

Python analysis is an editor aid. `ulang check` uses U declarations and explicit `.ui` interfaces. Neither `ulang check` nor `ulang fmt` runs the program or imports Python packages. The optional inspection mode and live interface generation can execute import code.

```sh
ulang check --style examples
ulang fmt --check examples
ulang python-stub math
ulang export-pyi examples/python-host/tickets.u
```

`check --style` also checks [U naming conventions](docs/naming.md) and suggests current spellings for declarations and standard members. It leaves source files untouched.

`python-stub` imports `math` in a separate interpreter and prints a U interface. `export-pyi` reads U declarations without running the module and prints a Python stub. See the [Python bridge guide](stdlib/python/README.md) for environment selection and the [typed ticket router](examples/python-host/README.md#type-check-a-batch) for a Python caller.

## Find and write API documentation

```sh
ulang doc Dict::getOrInsert
ulang doc --std --search 'option fallback'
ulang doc --std --open
```

In a project, `ulang doc` builds a searchable offline reference from `##` comments on public declarations. Run `ulang doc --check` to validate the documentation and `ulang test --doc` to execute trusted examples. See [Documenting U APIs](docs/documentation.md) for a complete library example.

## Reference and verification

| Topic | Guide |
| --- | --- |
| Scripts, projects and tests | [Command guide](docs/using-ulang.md) |
| Expressions, functions and classes | [Grammar](docs/grammar.md) and [type system](docs/type-system.md) |
| Sequence operations and training logs | [Collections](docs/collections.md) and [formatted output](docs/formatting.md) |
| Storage, references and failures | [Runtime](docs/runtime.md) and [core library](stdlib/core/README.md) |
| Engine selection and measurements | [Bytecode VM](docs/vm.md), [CPython comparison](docs/benchmarks-python.md) and [ML validation](docs/benchmarks-ml.md) |
| Foreign calls | [Python protocols](stdlib/python/README.md) and [numeric C bindings](docs/native.md) |
| Test coverage | [Regression suites](tests/language/README.md), [0.2 verification](docs/verification.md) and [0.1 repair history](docs/implementation-status.md) |

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --release
python scripts/test-docs.py --ulang target/release/ulang
python scripts/test-workflows.py --ulang target/release/ulang
python scripts/test-conversions.py --ulang target/release/ulang
node scripts/test-mnist.cjs
```

With the optional CPU packages installed, use `python scripts/test-python.py --ulang target/release/ulang` and repeat with `--with-stubs`. Verify the derivatives with `python scripts/test-transforms.py --ulang target/release/ulang`. Test model training, checkpoint reload and independent graph execution with `python scripts/test-ai.py --ulang target/release/ulang --with-export`. These checks require no dataset download.

Run `python scripts/package-source.py --list` to preview the public source files. Omit `--list` to build and verify the source archive in `target/dist`. The [editor package](editors/vscode-u/README.md) and [Python wheel](crates/u-python-ext/README.md) are separate builds.
