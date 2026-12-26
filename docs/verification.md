# U 0.2 verification

These tests exercise the Linux x86-64 build, the CPython bridge in both directions and the editor. The [0.1 repair record](implementation-status.md) documents the older macOS results. CI configuration alone does not verify a platform.

## Reproduce the core checks

Start with the [build instructions](../README.md#build-and-run). The checks below assume the default Python-enabled CLI. Set `PYO3_PYTHON` to the chosen interpreter before building. Use a matching environment for `ulang` and `python`.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --workspace --release
cargo build --locked -p u-cli -p u-lsp
cargo build --locked --release -p u-cli -p u-lsp
target/debug/ulang info --json
target/debug/ulang fmt --check examples
target/debug/ulang fmt --check stdlib
target/debug/ulang doc --std --check --test
target/debug/ulang check examples
target/debug/ulang check stdlib
python scripts/test-docs.py
python scripts/test-workflows.py --ulang target/debug/ulang --ulang target/release/ulang
python scripts/test-literals.py --ulang target/debug/ulang --ulang target/release/ulang
python scripts/bench-interop.py --quick target/debug/ulang target/release/ulang
python scripts/test-conversions.py --ulang target/debug/ulang --ulang target/release/ulang
node scripts/test-mnist.cjs
PYO3_NO_PYTHON=1 cargo test --locked -p u-cli --no-default-features --target-dir target/standalone
```

The [language corpus](../tests/language/README.md) exercises the CLI on valid and invalid programs. Its operator matrix checks 1,472 operand combinations, including sequence repetition, tuple concatenation, eager bitwise masks, short-circuit logic and containment. All 97 accepted combinations have reference results checked in automatic mode, in the interpreter and through CLI output.

The [differential driver](../scripts/test-workflows.py) compares 1,452 results per binary against CPython, including suspended generator functions, reordered keyword calls, live and saved methods across generator pulls, strict partial batches, comparison side effects, signed shifts, rest patterns, parallel assignment and the items still available after a lazy consumer stops. The [conversion matrix](../scripts/test-conversions.py) compares native scalar values against CPython, checks U's signed range and display conventions, and tests both static rejections and failures through dynamic aliases. The [literal comparison](../scripts/test-literals.py) checks string values against CPython, preserves the exact bytes of physical line breaks and rejects malformed strings. The source formatter runs on the examples and the bundled standard library.

Check the [SolidJS frontend](../tools/doc-ui/README.md) with `npm ci --prefix tools/doc-ui --ignore-scripts` and `npm --prefix tools/doc-ui run check`. The optional Playwright test exercises the generated HTML offline, including links, navigation, hostile markup and small screens.

## Package management

Put [uv](https://docs.astral.sh/uv/getting-started/installation/) and Git on `PATH`. CI uses uv 0.13.9. The Python integration tests use local wheel fixtures and an isolated package index. They skip their uv operations if the executable is unavailable. Check the version first to confirm full coverage.

```sh
uv --version
cargo test --locked -p u-cli --test uv_packages --test doctor --test package_cli
cargo test --locked -p u-cli --test native_packages --test git_packages --test resolver_stress
cargo test --locked -p u-cli --test workspaces
cargo test --locked -p u-project --test package_libraries
```

The [package guide](packages.md) also walks through a fresh PyPI install, a local library and a registry round trip. To verify reuse, run `ulang add requests` in a fresh application, then `ulang add requests --offline` in a second application with the same Python version and index. Run `ulang doctor` in both. Each should report its own interpreter and the same cache locations.

## Scientific packages

Install the [CPU example dependencies](../README.md#use-pytorch-from-u). Set `ULANG_PYTHON_TEST_ENV` to the absolute path of that virtual environment for the optional Rust tests. All examples below use either generated data or local inputs.

```sh
export ULANG_PYTHON_TEST_ENV="$VIRTUAL_ENV"
export OMP_NUM_THREADS=1 MKL_NUM_THREADS=1 OPENBLAS_NUM_THREADS=1
python scripts/test-docs.py --ulang target/release/ulang --scientific
python scripts/test-python.py --ulang target/release/ulang
python scripts/test-python.py --ulang target/release/ulang --with-stubs
python scripts/test-ai.py --ulang target/release/ulang --with-export
python scripts/test-transforms.py --ulang target/release/ulang
target/release/ulang run examples/python-pytorch/custom-model.u -- --fx
target/release/ulang run examples/python-pytorch/custom-model.u -- --compile
python scripts/bench-ml.py --ulang target/release/ulang --quick
cargo test --locked --release -p u-python --test scientific -- --ignored
cargo test --locked --release -p u-project --test python_inspect installed_package_interfaces -- --ignored
cargo test --locked --release -p u-lsp --test protocol project_environment -- --ignored --test-threads=1
```

Direct Python imports and generated `.ui` interfaces run the same applications. The scientific tests cover a U function as a SciPy optimizer callback, NumPy views and in-place writes, pandas transformations, tensor mask selection and gradients. The [derivative check](../scripts/test-transforms.py) compares per-example logistic gradients, the mean Hessian and its action on a direction with independent closed-form calculations. The PyTorch FX check compares a traced version of a U-defined model against its eager outputs and input gradients at three batch sizes. The [compiled training test](../examples/python-pytorch/README.md#compile-and-train-the-model) checks dynamic batches and momentum updates on the captured model, including the backward pass. The short paired speed test compares projection outputs, training loss and final weights exactly. Run the full [CPU benchmark](benchmarks-ml.md) on an idle machine for timings.

The [Pocket Transformer](../examples/python-ai/README.md) learns a small lookup task with a fixed split. The export test loads the graph in an isolated CPython process without U, then compares logits and attention over six batch sizes. The ordinary MNIST integration uses temporary synthetic samples. Only the separate [full-model test](benchmarks-ml.md#check-the-full-mnist-model) requires an existing checkpoint and an extracted local dataset.

## Python as the host

Install the local package in each interpreter you want to test. With the CPU dependencies installed, run the following commands at the source root.

```sh
python -m pip install ".[ipython]"
python -I scripts/test-python-host.py --scientific
python -I scripts/test-python-protocols.py --scientific
python -I scripts/test-bench-language.py
python -I scripts/bench-language.py --quick
python -I scripts/bench-stream.py --quick
python -I scripts/test-python-workers.py --scientific
python -I scripts/test-dlpack.py
python scripts/test-export-pyi.py --ulang target/release/ulang --host
python -I scripts/test-python-inspection.py
python -I scripts/test-python-imports.py --scientific
python -I scripts/test-ipython.py --scientific
python examples/python-host/route.py
python examples/python-host/stream.py
python examples/python-host/stream.py --workers 2
python scripts/test-notebook.py
```

The [CPython comparison guide](benchmarks-python.md) explains how to benchmark warm U calls, compare the full results and interpret the paired samples.

The [protocol checks](../scripts/test-python-protocols.py) exercise U methods called by Python syntax, including reflected arithmetic, hashing, string conversion, subscripting and context managers. NumPy and PyTorch cases check matrix operations and autograd. The host suite also checks the exception visible to Python logging during a U handler, nested callbacks and failed manager bindings.

The [DLPack check](../scripts/test-dlpack.py) verifies shared NumPy and PyTorch storage, positive strides, alias lifetimes and gradients after the U owner closes. The worker suite exercises independent thread owners, spawn-based process workers, repeated samples, two epochs of persistent PyTorch workers and identical final weights after training. The streaming checks partition documents across workers and compare the exact token IDs and masks in two epochs. The notebook check executes all saved cells and the Python and IPython examples in the three getting-started guides. Tests cover successful and failed initialization, lifetime and thread errors, callback reentry, exception identity and traceback, live exports, signatures, nominal classes and enums, scoped imports and reloads. The [ticket router](../examples/python-host/README.md) calls U through a PyTorch data loader. Its unpadded Python reference checks logits, loss, every gradient and predictions on longer sequences.

### Check Python callers of U modules

The [stub test](../scripts/test-export-pyi.py) parses the exported declarations, checks that no initializer or Python import ran during generation and compares signatures to the installed module with `--host`. For strict Python client checks against the [ticket router](../examples/python-host/README.md#type-check-a-batch), use the CPU environment above and an executable path to mypy.

```sh
python -m pip install "mypy==2.5.0"
python scripts/test-export-pyi.py --ulang target/release/ulang --host --mypy "$(command -v mypy)" --scientific
```

The checks require valid clients to pass and each deliberate error to appear with its expected diagnostic code. The scientific check loads the installed PyTorch type information. The basic syntax checks also work with a standalone U CLI and no installed U wheel when you omit `--host` and `--mypy`.

## Editor and packaging

```sh
cd editors/vscode-u
npm ci --ignore-scripts
npm test
npm run test:pyright
npm run test:snippets
cd ../..
python scripts/package-source.py
```

See [editor testing](../editors/vscode-u/README.md) for the official VS Code extension host with an isolated profile and a generated workspace. The [server guide](../crates/u-lsp/README.md) describes trust, inspection limits and latency measurement. The source packager reads an explicit set of public paths and checks archive members against those inputs.

### Verify the Python source distribution

Activate a supported Python environment and populate the Cargo cache once. The packaging script selects the Python extension and its dependencies from the public workspace. It checks the embedded U and Python files and rejects changes to dependency pins. The final two commands build from the source distribution using only cached dependencies.

```sh
python -m pip install 'maturin>=1.9.4,<2'
cargo fetch --locked
python scripts/package-python.py
CARGO_NET_OFFLINE=true python -m pip wheel --no-index --no-deps --no-build-isolation --wheel-dir target/wheels target/dist/ulang-0.2.0.tar.gz
```

## Interpreting the results

- The local software stack uses Linux x86-64, Rust 1.100.1, CPython 3.13.5 and 3.14.10, Node 24, PyTorch 2.16.0 CPU, torchvision 0.29.2, NumPy 2.5.5, SciPy 1.18.1 and pandas 3.1.2. Rebuild for other operating systems, processor architectures or Python ABIs.
- Python objects can be dynamic. Static tools should report uncertainty where declarations or live metadata are incomplete. Keep U callbacks on their owning interpreter thread and keep that owner open.
- [Automatic execution](vm.md) selects bytecode where it can preserve the specified behavior. Strict bytecode supports a subset. The runtime is single-threaded. Numerical libraries can manage their own threads and devices.
- The measurements describe these inputs and software versions. CUDA, Apple MPS, distributed training and free-threaded Python were outside the Linux test environment.
