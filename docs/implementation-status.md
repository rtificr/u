# U implementation record and upgrade guide

19 December 2026 · U 0.1.0 workspace

This is the historical 0.1 repair record. For the current language, see the [0.2 guide](../README.md) and [verification results](verification.md). In particular, the current operator matrix, engine coverage and Python integration have expanded since the original audit.

The [audit](language-audit.md), [findings register](language-findings.md) and [observations](language-audit-evidence.md) describe the earlier implementation. This page records the repairs, the choices made where the earlier language was ambiguous and the ways to verify them. The [test inventory](../tests/language/README.md) gives commands and explains the expected outcomes.

## Upgrading an existing program

1. Run `ulang check` at the project root. Address source and manifest errors first. A single file can be checked with `ulang check path/to/main.u`. Use `--json` for file names and byte offsets. A project check also reports errors in unused source, interfaces and tests.
2. Put separate statements on separate lines or use `;`. Use valid escapes and explicit generic binders. Declare a name before use, including types. Use an explicit result type for functions that return values. An unannotated function discards its tail expression.
3. Supply positional arguments before labels. Use labels declared by the callable. Use a concrete annotation to check an incoming dynamic value at runtime. Use `any` where dynamic values are intentional. Explicit references use `&T` and dereference with `*r`.
4. Publish only the module bindings needed by importers with `pub`. Move shared globals behind imports. Check that `name.ui` declares the right module and agrees with the public subset of `name.u`. Keep Python-only declarations in a standalone `.ui` file.
5. Use `popOption`, `getOption` and `removeOption` to distinguish absence from a stored unit. Check integer bounds and handle invalid indexes before mutation. A reference to a removed or shifted element expires.
6. For Python, select a virtual environment matching the embedded interpreter. Keep U-backed callbacks on the interpreter's thread. Use `python.keep` or `python.call_raw` when a built-in Python container must remain mutable by identity. Enable editor import inspection only for trusted code.
7. Use exact C numeric widths and signatures. Only reviewed math bindings run by default. The [native guide](native.md) describes the responsibility assumed by enabling raw native calls.
8. Preview changes with `ulang fmt --check` and run `ulang test`. A failed test no longer hides the rest of the suite. In VS Code, install the matching extension and rebuild both `u-lsp` and `ulang`.

## Repair register

### Process safety, file integrity and execution

| Finding | Implemented behavior | Verification |
| --- | --- | --- |
| U01 | Fallible integer magnitude parsing admits the signed minimum and diagnoses overflow at its source. | [Grammar tests](../crates/u-syntax/tests/grammar.rs), S01–S02 |
| U02 | Interface parsing stops at EOF, including inside fields. Incomplete input cannot keep the editor in a parser loop. | [Recovery](../crates/u-syntax/tests/editor_recovery.rs), S03, L05 |
| U03 | Operator resolution validates the member and signature before dispatch. | [Checker contracts](../crates/u-types/tests/contracts.rs), S04–S05 |
| U04 | Both engines use checked integer arithmetic for division, remainder, negation, powers, updates and overflow. Failed updates preserve storage. | [Execution](../crates/u-runtime/tests/execution.rs), S06–S08, S12–S13 |
| U05 | Array insertion permits the length as the last valid index. Removal and negative indexes have explicit bounds checks. | [Collections](../crates/u-runtime/tests/collections.rs), S09–S11 |
| U06 | The shared formatter preserves literal bytes and comments, verifies tokens and limits range edits. File changes are staged with a dry-run mode. | [Formatter](../crates/u-project/tests/format.rs), J08, J14, L07 |
| U07 | Rename follows binding identity. It declines unproven, conflicting, captured or read-only edits. | [Protocol tests](../crates/u-lsp/tests/protocol.rs), L01–L02 |
| U08 | The safe loader uses fixed system math prototypes. Arbitrary libraries require explicit trust and an unsafe Rust entry point. The unrelated library fallback is gone. | [Native fixtures](../crates/u-ffi/tests/ffi.rs), F07 |
| U09 | Lowering selects a whole supported program before execution. Bytecode branches implement lazy boolean evaluation. | [Bytecode](../crates/u-runtime/tests/bytecode.rs), B01–B08 |
| U10 | The two engines share environment, value-copy and statement-result rules, including across repeated runs. | [Execution](../crates/u-runtime/tests/execution.rs), R01–R02 |
| U11 | Assignment and mutating calls resolve the receiver once, retaining its storage through chained accesses. | [Semantics](../crates/u-runtime/tests/semantics.rs), O21–O23 |
| U12 | Member lookup resolves real fields and methods, supports temporary receivers and diagnoses unknown members. | C04–C05, C16, Y01 |
| U13 | Functions, field defaults and methods retain defining sources. Diagnostics include nested import and call sites. | [Module resolution](../crates/u-runtime/tests/resolution.rs), M05–M07 |
| U14 | A tracing pass reclaims dead U-owned cycles while reachable closures keep their captured bindings. Interpreter teardown expires callback contexts. | [Lifetime tests](../crates/u-runtime/tests/lifetime.rs), R05 |
| U15 | Parsing, inheritance, module and package traversal, evaluation and deep value copies have explicit limits or cycle detection. | [Syntax parity](../crates/u-syntax/tests/parity.rs), [execution](../crates/u-runtime/tests/execution.rs) |
| U16 | `const` protects a binding. Arrays and dictionaries copy by value. Explicit references track invalidation, and bound methods retain the receiver. | [Storage rules](runtime.md#copies-references-and-mutation), C13–C20 |

### Syntax, types and declarations

| Finding | Implemented behavior | Verification |
| --- | --- | --- |
| U17 | Looking for `else` consumes separators only when the branch exists. | P04–P05, P17–P18 |
| U18 | Adjacent statements require a boundary and repeated modifiers fail parsing. | P01–P02, P08 |
| U19 | The grammar defines escapes, number limits, precedence and delimiters. Invalid escapes and nonfinite literals produce errors. | [Grammar](grammar.md), P03, P07, P09–P10, P13–P16 |
| U20 | The syntax tree retains type binders, nested type nodes and their spans. The checker resolves parsed source from those nodes. Display strings remain available to embedders. | [Type parser](../crates/u-syntax/src/types.rs), T31–T34, T64 |
| U21 | Sources and interfaces share type syntax. Interface parsing preserves fields, parameters and member spans. Standalone interfaces are checked explicitly. | M16–M17, M22–M23, J09 |
| U22 | Direct decorators and zero-argument factories differ. Declaration targets, application order and intrinsic signatures are checked. | O16–O20, O35, B05–B08 |
| U23 | Lexical declarations, mutable bindings, imports and implementations have scoped identities. Named recursion is allowed. | [Scope rules](type-system.md), T01–T04, T28, T44, T49 |
| U24 | Known noncallables are rejected. Argument expressions are checked even for dynamic calls. | T03–T05, T56, Y10, Y14 |
| U25 | Calls bind arguments in source order with label and duplicate checks. Host interfaces support positional-only, keyword-only, defaulted and variadic parameters. | [Call checker](../crates/u-types/src/calls.rs), T36–T38, E08–E09, F06 |
| U26 | Reachable alternatives remain visible across branches and mixed collections. Concrete consumers require every known alternative to fit. | T09, T25–T27, T55 |
| U27 | Returns propagate through expressions. Functions and lambdas check all reachable exits, including empty loops and incomplete branches. | T10–T16, T43, T60 |
| U28 | Ordinary int-to-float widening converts at runtime. C calls require exact types. | [960 operator combinations](../crates/u-cli/tests/operators.rs), T17–T20, F04 |
| U29 | Reference types retain the pointee contract. Addresses require places and protected bindings cannot be borrowed directly. | [Reference tests](../crates/u-types/tests/reference.rs), T21–T23 |
| U30 | The checker validates keys, index types, writable targets and iteration. Dictionary iteration yields pairs. | T06–T08, T39–T42, T53 |
| U31 | Generic binders are explicit and rigid. Each call gets fresh substitutions. Applied types check arity. | T29–T32, T57–T58, T62–T63 |
| U32 | Nested types substitute recursively. Function compatibility checks parameters contravariantly and results covariantly. | T35, T47, T64 |
| U33 | Runtime checks narrow dynamic values at typed boundaries. Empty unannotated collections start dynamic. | [Runtime contracts](../crates/u-runtime/src/contract.rs), T24, T27, T50, T59, Y12 |
| U34 | Class objects and instances have distinct contracts. Constructor, field, callable and receiver types are checked. | O01–O04, O15, O25, O27, O29, O32–O33 |
| U35 | Defaults run in the defining scope for each instance, from base fields through derived fields. | O05–O06 |
| U36 | Subclasses are assignable to base types. Overrides must remain compatible. | O07–O08 |
| U37 | Explicit implementations check full signatures, declared members and conflicts. | [Interfaces](../crates/u-runtime/tests/interfaces.rs), O09, O12–O14, P12 |
| U38 | Operator protocols require explicit implementations. Built-in boolean short-circuiting and custom operator calls have distinct evaluation rules. | O10–O13, O26, O30–O31 |
| U39 | Match checks instantiated owners, variant arity and exhaustive coverage, including `Option` and `Result`. | E01–E07, E22, E26 |
| U40 | Constructors and patterns retain enum identity. Discriminators must be distinct literals of the declared type. Only a matching receiver binds an instance call. | E08–E16, E20–E21, E24–E27 |
| U41 | Equality covers enum owners and payloads, structural containers, instance identity and custom `Eq`. Membership follows the same rule. | E14, C08 |

### Core, projects and interoperation

| Finding | Implemented behavior | Verification |
| --- | --- | --- |
| U42 | Option-returning collection operations distinguish missing items from unit. Existing unit-returning APIs are typed dynamically. | [Migration table](../stdlib/core/README.md#collections-and-absence), C01–C03, C21, C23 |
| U43 | Native and user-defined iteration yield actual prelude options and share the loop protocol. | E17–E18, C09–C12, C22 |
| U44 | Ranges advance lazily. An early exit preserves remaining elements. Collection iterators take snapshots. | [Collections](../crates/u-runtime/tests/collections.rs), C11 |
| U45 | Core declarations and intrinsic links are validated against the shared contract inventory, including owner and signature. | [Core tests](../crates/u-runtime/tests/core.rs), [contracts](../crates/u-syntax/src/contracts.rs) |
| U46 | Cached core metadata feeds fresh interpreter bindings and editor declarations. The core guide inventories methods and Unicode operations. | [Core guide](../stdlib/core/README.md), [core tests](../crates/u-runtime/tests/core.rs) |
| U47 | The project graph analyzes all reachable U modules before running any statement. Static commands do not import or link foreign code. | [Project tests](../crates/u-project/tests/analysis.rs), M01–M02, M07, M18, J11 |
| U48 | A source and its optional interface resolve as one candidate. Ownership and export conformance errors point into the interface. | M12–M16, M19, M21, J12–J13 |
| U49 | Isolated module scopes expose only public top-level exports. Aliases share live bindings. | [Module tests](../crates/u-runtime/tests/modules.rs), M03–M04, M10, M20 |
| U50 | Loading tracks the active chain. Only successful initialization is cached. A failed module can be retried. | M11, R04 |
| U51 | Typed TOML parsing validates keys, versions, local path dependencies and transitive cycles. Conflicting providers require a local resolution. | [Manifest code](../crates/u-project/src/manifest.rs), J01–J07, J10 |
| U52 | Project tests see the package source root. Selection runs only the requested scripts in isolated processes with a combined summary. | [CLI tests](../crates/u-cli/tests/commands.rs), J04 |
| U53 | Discovery skips symlinks and generated directories. Formatter writes preserve permissions, stage all files and check for stale input before replacement. | [File tests](../crates/u-project/tests/format.rs), J09 |
| U54 | Exact primitive conversion preserves Python subclasses, large integers and opaque numeric values. Lossy dictionary keys are rejected. | [Conversion tests](../crates/u-python/tests/protocol.rs), Y01–Y03, Y09 |
| U55 | Callbacks retain the original interpreter, loaders and captured state. Expired or cross-thread invocations report errors. | Y04–Y05, Y08, Y12, Y16, R05 |
| U56 | Conversion is bounded and identity-aware. Shared environment discovery, explicit selection and a nonthrowing iterator helper are available. | [Bridge guide](../stdlib/python/README.md), Y06 |
| U57 | Static checks and the loader validate a common set of exact numeric prototypes. The C fixture exercises all 18 supported signatures. | [Native tests](../crates/u-ffi/tests/ffi.rs), F01–F06 |

### Tooling and delivery

The [stdio suite](../crates/u-lsp/tests/protocol.rs) exercises the server through the same framing used by editors. The [VS Code guide](../editors/vscode-u/README.md) explains workspace trust and client setup.

| Finding | Implemented behavior | Verification |
| --- | --- | --- |
| U58 | Navigation resolves scoped symbols, aliases, class members and implementation edges. Virtual sources cover bundled declarations and inspected Python modules. | L01–L03, L10 |
| U59 | Resolve requests return the completion item or lens with its original fields and reference data. | L03 |
| U60 | Open buffers override disk, dependent diagnostics follow changes and versions, and interfaces report at their own URIs. | L04–L06 |
| U61 | Range requests restrict edits, hints and tokens. Syntax fixes require a verified result. | L07–L08 |
| U62 | Call context and receiver types guide signatures and member completion, including nested calls and labels. | L09–L11 |
| U63 | Token classes, positions and type hints use compiler information with recovery for incomplete input. | L07, L11 |
| U64 | Outlines and hierarchies use declarations and resolved call sites, distinguishing recursion from incidental text. | L03, hierarchy tests |
| U65 | Parsed imports prefer U sources and static declarations. Executable Python inspection requires trust and an explicit request or opt-in. | L12 |
| U66 | Bounded background inspection drains both streams, separates noisy output, supports timeout and cancellation and reports failures. | L13 |
| U67 | Syntax and metadata caches reuse unchanged text and environment results. A repeatable benchmark measures cold launches and warm edits, search and tokens. | [Latency measurements](../crates/u-lsp/README.md#linux-latency-sample), L14 |
| U68 | The transport bounds frames, distinguishes shutdown and errors, and handles file URIs, UTF-16 offsets, cancellation and folder changes. | [Protocol implementation](../crates/u-lsp/src/protocol.rs) |
| U69 | The extension awaits startup, disposes the client, handles settings changes and exposes run, check, test, inspection and interface generation commands. | [Extension host tests](../editors/vscode-u/test/host.js) |
| U70 | The corrected model checks numerical output. Separate examples cover gradients, training, data loading and unrelated Python packages. | [Real-library driver](../scripts/test-python.py), [offline signatures](../crates/u-cli/tests/commands.rs) |
| U71 | The public CLI corpus, operator table, engine tests and LSP requests run under both build profiles. | [Test inventory](../tests/language/README.md), [CI](../.github/workflows/ci.yml) |
| U72 | Build and upgrade guides, the grammar, type and runtime references and executable documentation cover Python-enabled and standalone builds. | [Quick start](../README.md), [documentation checks](../scripts/test-docs.py) |
| U73 | Formatting, strict lint and packaging exclusions cover the refactored workspace. The VSIX excludes local settings, scratch files and development-only dependencies. The source packager verifies every included file. | [VSIX rules](../editors/vscode-u/.vscodeignore), [source archive](../scripts/package-source.py) |

## Local verification

The following results describe an Apple Silicon macOS run using Rust 1.98.1. Each test command is listed in the [suite guide](../tests/language/README.md) or the [server guide](../crates/u-lsp/README.md). Counts for the alternate configurations overlap the workspace tests.

| Check | Result |
| --- | --- |
| Workspace, CPython 3.14.7 | 295 tests passed in debug and 295 in release. The three opt-in tests also passed separately in release. |
| Other build configurations | 60 CLI and bridge tests passed with CPython 3.13.14. A CLI built without PyO3 passed 24 tests. |
| Language conformance | All 214 programs and 37 project or module fixtures matched the expected phase and output. The 960 operator cases include both direct and printed forms. |
| Reference and formatting | 37 U or interface examples checked across eight documents. The source examples ran. All library and example files passed `check` and `fmt --check`. Rust formatting and strict Clippy passed. |
| Editor | 44 regular server tests, three Node tests and an isolated VS Code host run with the extracted VSIX passed. The optional tests exercised native package metadata and a Unicode latency benchmark. |
| Generated interfaces | The separate opt-in generator test produced checked declarations for NumPy, PyTorch and its neural-network submodule. Real callers compiled against them. |
| Real applications | All six third-party CPU examples and the [SQLite callback example](../examples/python-stdlib/main.u) passed directly and again with generated interfaces. The U-defined data source trained a linear regression model from a mean squared error of 11.24878 to 1.49 × 10⁻⁹. All four parameter tensors of the custom model and the input received gradients. SciPy integrated a U callback to 0.3333333333333333. |

The real-library run used PyTorch 2.16.0, torchvision 0.29.2, NumPy 2.5.5, pandas 3.1.2 and SciPy 1.18.1. These versions record one tested combination. Run `python3 scripts/test-python.py` and repeat with `--with-stubs` to compare the two modes with a different installation.

## Verification boundaries

* The local platform is Apple Silicon macOS. CPython 3.14 and 3.13 builds and a CLI without embedded Python exercise different paths. The CI configuration adds Linux and macOS jobs. A configured job is not evidence of a hosted run.
* The CPU integration suite uses actual PyTorch, torchvision, NumPy, pandas and SciPy. Its MNIST checks use temporary synthetic data for training, checkpoint reload and export.
* In a separate [full MNIST run](../examples/python-pytorch/README.md#train-and-evaluate-mnist), the U classifier trained for 14 epochs on Apple MPS and scored 9,953 out of 10,000 on the test split. CPU evaluation after reloading the model gave the same count. Browser inference agreed with CPU PyTorch on every predicted digit, with maximum absolute logit error below 0.00001. This measures one checkpoint on MNIST. Accuracy on user drawings can differ. CUDA and distributed training were not tested here.
* Host libraries that expose little metadata may need a reviewed interface or adapter for precise typing. Dynamic Python imports remain valid. Opaque host class declarations do not establish Python instance identity.
* U-backed callbacks must stay on the interpreter thread while it is live. External object graphs retain their own references. Interpreter processes use one CPython environment. See the [Python lifetime and conversion rules](../stdlib/python/README.md).
* Bytecode handles a defined subset. Auto mode falls back before execution. Package dependencies are local paths. Formatter replacement is atomic per file. See [commands and discovery](using-ulang.md).
