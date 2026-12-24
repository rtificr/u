# U language audit and repair plan

> **Historical baseline.** This document describes the workspace before the repairs. Source line numbers and observations refer to that snapshot. See the [implementation record](implementation-status.md) for the current behavior, migration notes and verification results.

19 December 2026 · Workspace version 0.1.0

**I recommend delaying a general release.** All 96 existing tests passed in both profiles, yet the audit found programs that pass checking and then crash, lose a write or silently produce the wrong type. Both formatters can change string contents. Protect users’ files and eliminate process failures first. Then make checking, execution and editor behavior agree.

The [findings register](language-findings.md) groups the work into **73 repair items**. Ten are P0, 49 are P1, 13 are P2 and one is P3. These counts include implementation gaps and design decisions. The [evidence guide](language-audit-evidence.md) records exact inputs, controls and observed results. This audit changes documentation only.

[Implementation sequence](#implementation-sequence) · [Language decisions](#decisions-to-record-before-changing-semantics) · [Scope and limits](#audit-basis-and-limits) · [Commands](#baseline-commands)

## What matters most

| Risk | Evidence | First action |
|---|---|---|
| User edits can corrupt source | [J08 and J14](language-audit-evidence.md#project-commands) changed string lengths from 6 and 4 to 3. [L01 and L07](language-audit-evidence.md#language-server-requests) returned six proposed rename edits instead of two and a whole-file edit for a single-line format request. | Stop edits when literal preservation, scope or range cannot be proven. Keep safe read-only operations available. |
| Ordinary input can terminate or stall the toolchain | [S01–S13](language-audit-evidence.md#process-failures-and-boundary-controls) reproduce lexer and checker panics, an interface parser hang, arithmetic faults and invalid array indexes. Opening an unrelated source can hang the server if an unfinished interface is indexed. | Turn each into a bounded, source-located U error. Test server survival and both build profiles. |
| Execution can silently change meaning | [B01–B08](language-audit-evidence.md#bytecode-selection) show that adding `print` changes short-circuiting, reference and decorator behavior. [O21–O23](language-audit-evidence.md#objects-and-decorators) lose a write or evaluate a receiver twice. | Restrict bytecode eligibility immediately. Resolve writable locations once and prove parity before expanding optimization. |
| Native declarations carry unverified assumptions | [F07](language-audit-evidence.md#native-functions) resolved a symbol on macOS even though the requested library was absent. Native calls rely on caller-supplied signatures. | Remove the broad fallback and make the ABI trust boundary explicit. Do not test mismatched native calls. |
| Checking and execution use different program information | [M01, M05 and M21](language-audit-evidence.md#modules-and-interfaces) show unchecked imported code, imports relative to the wrong file and an interface promising a string while returning an integer. | Resolve one program graph with source ownership and use it for checking, execution and editor queries. |

## Implementation sequence

The U numbers link to the [register](language-findings.md), which supplies source locations, example IDs and individual acceptance tests. The dependencies below allow independent repairs to land without waiting for a full rewrite.

### 1. Contain the release blockers

| Step | Area and findings | Completion gate |
|---|---|---|
| 1A | Test infrastructure · [U71](language-findings.md#examples-coverage-and-distribution) | Add a subprocess harness under `tests/language` or the CLI integration tests. Capture phase, exit, stdout, diagnostic file and span. Use temporary workspaces and deadlines. Land the failing regression with each repair. Preserve passing controls. |
| 1B | Syntax, types, runtime · [U01–U05](language-findings.md#process-failures-and-source-integrity) | All S cases finish with the intended value or a U diagnostic in debug and release. A single LSP session survives editing through each bad input. Check that failed mutations preserve previous state. |
| 1C | CLI and editor writes · [U06–U07](language-findings.md#process-failures-and-source-integrity) | Share literal-preserving normalization. Decline unprovable edits and temporarily withdraw unsupported edit capabilities. Check idempotence and byte equality of string tokens. Limit rename to resolved, writable references. Restore full rename after 3A and 5B. |
| 1D | Execution paths · [U09](language-findings.md#execution-engines-storage-and-diagnostics), [U11–U12](language-findings.md#execution-engines-storage-and-diagnostics) | Fall back before executing any unsupported program. Confirm lazy boolean behavior and exactly one evaluation of an indexed receiver. Verify object-field and module-field mutations, read-only calls on temporaries and errors for missing members. |
| 1E | Native boundary · [U08](language-findings.md#process-failures-and-source-integrity), [U57](language-findings.md#python-and-c-integration) | Validate the supported signature subset without loading a library. State the exact ABI and trusted-use policy. Test matching C fixtures and missing libraries. Keep dynamic native invocation behind an explicit trust decision. |

Start 1B–1E independently once the harness can reproduce their cases. **Gate 1** requires all ten P0 items fixed or the affected operations explicitly unavailable. For 1C, the interim safe state is to decline an uncertain edit. Full cross-file rename depends on the resolver in 3A and editor integration in 5B.

### 2. Give every declaration a source and a stable identity

| Step | Area and findings | Completion gate |
|---|---|---|
| 2A | Parser and source model · [U13](language-findings.md#execution-engines-storage-and-diagnostics), [U15](language-findings.md#execution-engines-storage-and-diagnostics), [U17–U21](language-findings.md#syntax-and-declaration-model) | Retain file IDs, ranges, generic binders and structured type syntax. Use common parsing for `.u` and `.ui` types. Check every truncation of representative declarations. Verify that M05 resolves relative to the function definition and that M06/M07 report the correct file. |
| 2B | Project loader · [U51–U53](language-findings.md#packages-modules-and-cli) | Parse manifests strictly, preserve standalone scripts, construct local package roots and define file selection. Exercise `new → run → check → test → fmt --check`, then J01–J14. Match explicit-file and project diagnostics. |
| 2C | Resolver and module cache · [U47–U50](language-findings.md#packages-modules-and-cli) | After 2A and 2B, resolve U source, optional interface, export owner and foreign fallback once. Validate the complete reachable U graph before effects. Test private names, live aliases, cycles, stale interfaces, retries, test imports and nested dependencies. |

**Gate 2** requires CLI, runtime and editor to agree on file identity and dependency selection. Checking a project must not execute its foreign code. The interface and implementation must describe the same exported API.

### 3. Make known types enforceable

| Step | Area and findings | Completion gate |
|---|---|---|
| 3A | Scopes, types and calls · [U23–U25](language-findings.md#gradual-types-and-control-flow), [U29](language-findings.md#gradual-types-and-control-flow), [U31–U33](language-findings.md#gradual-types-and-control-flow) | Build on 2A and 2C. Resolve names and mutability, separate unknown from dynamic values, instantiate declared generics and validate arguments even to dynamic callees. Check negative cases plus valid generic callbacks and Python keyword calls. |
| 3B | Control flow and numeric rules · [U26–U28](language-findings.md#gradual-types-and-control-flow), [U30](language-findings.md#gradual-types-and-control-flow) | Track every reachable return and tail expression, including nested lambdas and matches. Apply the agreed conversion and indexing policy. Repeat the [832-combination sweep](language-audit-evidence.md#operator-matrix) with assertions on values, errors and process exits. |
| 3C | Declarations, objects and operators · [U22](language-findings.md#syntax-and-declaration-model), [U34–U38](language-findings.md#objects-interfaces-and-enums) | Collect class and interface signatures before checking bodies. Type constructors, receivers, overrides, callable instances and decorators. Validate operator contracts. Test inherited init, custom unary and binary operators, short-circuiting and duplicate implementations. |
| 3D | Enums and equality · [U39–U41](language-findings.md#objects-interfaces-and-enums) | Check instantiated variants and payloads. Use owner identity for matching and one equality rule across engines and collections. Missing Result arms fail checking. Valid Option and Result combinators preserve their types. |

**Gate 3** requires positive and negative tests for each construct. Pair each valid use with a wrong assignment that must fail. This exposes accidental inference of `any`.

### 4. Align runtime behavior, library contracts and interop

| Step | Area and findings | Completion gate |
|---|---|---|
| 4A | Interpreter and bytecode · [U10](language-findings.md#execution-engines-storage-and-diagnostics), [U14](language-findings.md#execution-engines-storage-and-diagnostics), [U16](language-findings.md#execution-engines-storage-and-diagnostics) | Compare forced paths on result, error span, state, aliasing and effects across repeated runs. Test closure survival and reclamation. Keep the restricted path from 1D until all applicable comparisons pass. |
| 4B | Core library · [U42–U46](language-findings.md#core-library-and-iteration) | After 3C–3D, validate every bundled declaration and intrinsic. Make absence explicit, bind real Option values and consume iterators lazily. Native and U-defined iterators pass the same tests, including early exit. |
| 4C | Python bridge · [U54–U56](language-findings.md#python-and-c-integration) | Preserve opaque values and exact numerics, detect lossy conversions and retain owner services for callbacks. Test Python environment selection, callbacks, exceptions and conversion limits. Include the working math, keyword and async controls. |

**Gate 4** requires the library to validate its own contracts and both runtime paths to agree. A migration note and updated tests must accompany every intentional compatibility change.

### 5. Verify editor behavior and distribution

| Step | Area and findings | Completion gate |
|---|---|---|
| 5A | Independent editor fixes · [U59–U61](language-findings.md#editor-and-language-server), [U65–U66](language-findings.md#editor-and-language-server), [U69](language-findings.md#editor-and-language-server) | Start after 1A. Test real stdio request envelopes, unsaved overlays, safe code actions and inspection with disabled, local, noisy and large modules. Activate and stop the installed extension in a test host. |
| 5B | Semantic editor features · [U58](language-findings.md#editor-and-language-server), [U62–U64](language-findings.md#editor-and-language-server), [U67–U68](language-findings.md#editor-and-language-server) | Use results from 2C and 3A–3D. Assert exact locations for definitions, references, rename and call hierarchy. Check ranged responses, cancellation and versions. Compare cold and warm timings to L14. Withdraw inaccurate capabilities until supported. |
| 5C | Examples and packaging · [U70](language-findings.md#examples-coverage-and-distribution), [U72–U73](language-findings.md#examples-coverage-and-distribution) | Repair the PyTorch example and verify the expected ReLU output near `[[1.0, 2.4], [2.8, 4.5]]` with floating-point tolerance. Document installation, supported platforms and known limits. Test packaged contents and clear strict lint. |

**Release gate** requires the P0 and P1 acceptance tests, debug and release suites, formatting and strict lint to pass on supported targets. Track every deferred P2/P3 item with a documented limitation or an assigned follow-up. Include a real extension-host run and matching native fixtures for each supported platform before claiming that coverage.

## Decisions to record before changing semantics

These are proposed defaults where the current sources disagree or leave the rule open. They are not claims about an existing specification.

| Question | Recommended starting point | Compatibility consequence |
|---|---|---|
| What does a typed boundary guarantee? | Reject known mismatches, allow explicit `any`, and check narrowing from dynamic values at the boundary. Treat missing U names as errors. | Previously unchecked dynamic calls may fail earlier. Provide diagnostics naming the boundary. |
| How should numbers behave? | Use checked i64 arithmetic. Preserve integer division for two ints. Promote mixed U numeric operations consistently and convert actual values on accepted float assignments. Require exact C signatures. | Define rounding for large values. S08, S13, T17–T19 and T51–T52 change behavior. |
| What counts as a return? | Discard the final expression value in both body forms for functions returning unit, reject top-level return, and have while and for produce unit. A value-returning function must produce a compatible value on every reachable exit. | T12 becomes valid, while partial returns and accidental last-iteration values stop passing silently. |
| How do collections signal absence? | Provide Option-returning lookups and removals. Introduce them alongside current helpers first or version a breaking change. Use errors for invalid positional indexes. | The existing missing-key test explicitly expects unit. Migrate callers and document the distinction between missing and stored unit. |
| How do references and equality work? | Start from the tested array-copy and explicit-sharing rules. Preserve instance identity. Invalidate references when structural edits would silently retarget them. Use owner-aware structural equality for enum values with comparable payloads. | Document const binding versus deep immutability and behavior of borrowed slots, collection comparison and custom Eq. |
| Which contracts are public? | Preserve explicit interface syntax. Resolve overloads through validated implementations, distinguish associated functions from instance methods, and reserve internal intrinsic links for the core library. | Existing same-named methods and user `@lang` declarations need diagnostics or a transition period. |

## Audit basis and limits

I inspected the 25 Rust files across all seven first-party crates, their tests, the core and Python libraries, examples, user guide and VS Code extension. I compared [documented behavior](using-ulang.md), source declarations, positive and negative tests, and the behavior of different tools. Where these disagree, the register identifies the choice to make. No Git metadata was available to pin a commit.

| Local check | Outcome |
|---|---|
| Rust and Cargo 1.98.1, Apple Silicon macOS, CPython 3.14.7, PyO3 0.23.5 | Workspace builds succeeded in debug and release. Each profile passed 96 tests. |
| Rust formatting and lint | Formatting passed. Normal Clippy reported six distinct warnings at syntax:343, types:1329, runtime:399/400/664 and LSP server:1419. Strict lint stopped at the first type-complexity warning. |
| [Focused cases](language-audit-evidence.md#reproducing-the-checks) | 214 CLI cases and 37 multi-file fixtures in each profile, plus a release operator sweep, five embedding probes and 14 groups of LSP observations. All 251 CLI and multi-file cases reproduced from the Markdown in both profiles. These include controls and intentional errors. |
| Shipped code | Fibonacci printed 89. A new project passed the guide’s workflow. Seven of eight core `.u` files passed direct checking. The primitive declarations failed. Bundled `python.ui` failed through normal interface loading. |
| Examples and editor | Both PyTorch programs passed static checking. The small example stopped at missing torch. Its expected numbers above are calculated from the example inputs. MNIST training was not run. Node 26.5.0 accepted the extension syntax. The language server was exercised over stdio. |

The audit used temporary files outside the source tree. It did not run a VS Code extension host, install third-party ML packages, download datasets, test other operating systems, exhaust memory or call deliberately mismatched C symbols. No dependency vulnerability assessment or formal proof of completeness was performed. New syntax and ecosystem features without a documented commitment are outside the defect count.

### Baseline commands

Run these from the workspace root. The strict lint and two library checks described above are known failures. To reproduce the Python interface failure, follow M17 in the [module fixtures](language-audit-evidence.md#modules-and-interfaces).

```sh
cargo build --workspace --locked
cargo build --workspace --locked --release
cargo test --workspace --locked --no-fail-fast
cargo test --workspace --locked --release --no-fail-fast
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
node --check editors/vscode-u/extension.js
target/debug/ulang run examples/fib.u
target/debug/ulang check examples/python-pytorch/main.u
target/debug/ulang check examples/python-pytorch/mnist.u
target/debug/ulang check stdlib/core/primitives.u
```
