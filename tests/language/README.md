# Executable language regressions

These fixtures retain the case IDs from the [original audit](../../docs/language-audit-evidence.md). They specify the behavior that the current compiler and runtime must deliver. The [repair record](../../docs/implementation-status.md) connects those results to the design changes.

## Run the suites

Run these commands at the workspace root. The standard tests use a Rust toolchain, a C compiler and CPython with its standard library. They do not download datasets or require third-party Python packages.

```sh
cargo test --locked -p u-cli --test corpus
cargo test --locked -p u-cli --test operators
cargo test --locked -p u-cli --test commands
cargo test --locked -p u-lsp --test protocol
cargo test --locked --workspace
cargo test --locked --workspace --release
cargo test --locked -p u-cli --no-default-features
```

Use `cargo test --locked -p u-cli --test corpus objects -- --nocapture` to run one group. The [driver](../../crates/u-cli/tests/corpus.rs) includes the JSON lines at compile time. Each case runs the real CLI in a fresh directory with a process deadline. The [subprocess helper](../../crates/u-cli/tests/common/mod.rs) captures stdout and stderr independently and rejects panics, unexpected terminations and hangs.

## What gets checked

| Input | Assertion |
| --- | --- |
| [214 programs](cases.jsonl) | Exactly one outcome per ID. 105 programs require a static diagnostic, 21 require a runtime error after a successful check, and 88 require successful execution with the stated stdout. |
| 109 programs that pass checking | Formatting preserves the token stream, parses again and reaches a fixed point after one pass. |
| [23 module and 14 project fixtures](projects.jsonl) | 82 ordered command invocations check module ownership, cycles, imports, manifests, selection, formatting, diagnosis before side effects and test summaries. |
| [Operator table](../../crates/u-cli/tests/operators.rs) | Eight left operands × 23 binary operators × eight right operands. Both bare and printed forms have the same static outcome. Each of the 97 accepted combinations has a reference value checked in automatic mode, the interpreter and CLI output. |
| [CLI workflows](../../crates/u-cli/tests/commands.rs) | Project creation, JSON offsets, read-only checks, failure isolation, explicit engines, host interfaces, generated stubs, CLI arguments, Python environment errors and Python-free execution. |
| [Editor protocol](../../crates/u-lsp/tests/protocol.rs) | Framed requests against a real server process exercise overlays, symbol identity, safe edits, malformed input, cancellation, trust and module inspection. |

Each row of `cases.jsonl` contains `id`, `source`, optional `api.ui`, and one of `reject`, `runtime` or `stdout`. Error expectations are stable message substrings. Static offsets must designate a valid UTF-8 slice in the reported file. Trailing newlines are ignored when comparing a successful program's stdout. The groups are S for input and arithmetic limits, B for engine selection, P for parsing, T for types, O for objects, E for enums, C for collections, Y for Python and F for C.

Each row of `projects.jsonl` provides a relative file tree and a sequence of steps. M cases start at the temporary root. J cases start inside `app`. Each step specifies `args` and either `error` or `stdout`, with an optional stderr `summary`. The M17 fixture installs the bundled Python interface. Python-free builds still check Python scripts and omit execution steps that require the bridge.

## Differential and integration checks

The [workflow driver](../../scripts/test-workflows.py) generates bounded programs with a fixed seed and compares their printed values to CPython, including the unconsumed tail of streams. The [guide runner](../../scripts/test-docs.py) checks local links against the distribution inventory, compiles U and interface blocks, runs the programs and checks formatter idempotence. For full commands, optional scientific packages, import tests, standalone export and editor validation see [U 0.2 verification](../../docs/verification.md).

## Other checks

* [Parser recovery](../../crates/u-syntax/tests/parity.rs), [checker contracts](../../crates/u-types/tests/contracts.rs), [execution](../../crates/u-runtime/tests/execution.rs), [lifetime](../../crates/u-runtime/tests/lifetime.rs) and [module loading](../../crates/u-runtime/tests/modules.rs) exercise internal invariants and embedding APIs.
* [Python protocol tests](../../crates/u-python/tests/protocol.rs) use standard library modules and local fixtures. [Native tests](../../crates/u-ffi/tests/ffi.rs) compile matching C functions for every supported ABI shape.
* Run `cargo build --locked -p u-cli -p u-lsp` followed by `python3 scripts/test-docs.py` for the executable documentation. Run `npm ci --ignore-scripts` and `npm test` in [editors/vscode-u](../../editors/vscode-u/README.md) for the client.
* With the [example packages](../../examples/requirements.txt) installed, run `python3 scripts/test-python.py` for numerical, gradient, data loading and callback checks. Add `--with-stubs` to generate temporary module interfaces, validate and format-check the copies, and repeat the execution checks. The MNIST exercise uses temporary synthetic IDX files. Use `cargo test --release --locked -p u-project --test python_inspect installed_package_interfaces -- --ignored` for the generator. The [language server guide](../../crates/u-lsp/README.md) lists the other optional package-inspection and latency tests.

When adding cases, keep each ID unique, add a positive control for a new rejection rule, update the inventory assertion and include both profiles in the verification run.
