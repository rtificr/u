# U execution engines

`ulang run` and `ulang test` use `--engine auto` by default. Both commands
check the program before running it. The runtime decides whether it can
lower the entire program before executing the first statement. This keeps
the choice of engine from repeating an assignment or a call to `print`.

| Mode | Execution |
| --- | --- |
| `auto` | Use bytecode when the program fits a supported subset. Otherwise interpret it and accelerate eligible scalar helpers, loops and comprehensions. |
| `interpreter` | Walk the syntax tree, including calls to scalar helpers. Use this mode as the reference for comparisons. |
| `bytecode` | Require whole-program bytecode. Report `program requires the interpreter` before any statements run if lowering fails. |

For example, save this as `sum.u`. All three modes print `30`.

```u
fn square(x: int) -> int: x * x

let total: int = 0
for n in range(5) {
    total += square(n)
}
print(total)
```

```sh
ulang run sum.u
ulang run --engine bytecode sum.u
ulang run --engine interpreter sum.u
```

## Collection operations in interpreted code

A direct call to a native `append`, `push`, `len` or `isEmpty` method can skip creating a bound function and building an argument list. U resolves the receiver before evaluating the arguments. A class or Python object with the same method name still uses normal lookup. Saved array methods keep their original storage, including after rebinding a variable.

`batched` can move consecutive scalar values from a native array snapshot or a range into the current batch. This also applies when a generator is already delegating to that cursor with `yield from`. It consumes at most the unfilled portion of a batch. The runtime returns to the ordinary pull path before garbage collection, resuming other generator statements, performing a conversion, or calling a host. The [stream benchmark](benchmarks-ml.md) checks the resulting masks, token IDs, pull order and failures.

In `auto` mode, a generator loop that appends primitive values to typed arrays can process several consecutive rows together. The runtime checks the actual source cursor, destination arrays and element types first. A final length check such as `if ids.len() == width` can still trigger a `yield`. Execution switches back to the ordinary loop before pulling the row that would take that branch. The checks run again after suspension. An alias between two destinations, an implicit conversion or an effectful argument keeps the loop on the ordinary path.

## What can run as bytecode?

The VM has two whole-program compilers. Each handles a different set of
programs. Combining features from both columns can require the interpreter.

| | General stack bytecode | Scalar bytecode |
| --- | --- | --- |
| Values | Primitive literals, strings, arrays, tuples and reads from existing bindings | `int`, `float`, `bool` and `()` |
| Bindings | Undecorated top-level bindings, assignments and updates to names | Top-level and block bindings, typed parameters, assignment, compound assignment and updates to names |
| Expressions | Arithmetic, comparisons, negation and short-circuit booleans | The same operators plus blocks, `if`, `while`, `break`, `continue` and `return` inside functions |
| Iteration | — | `for name in range(...)` using the prelude range and positional arguments |
| Calls | — | Direct calls to earlier top-level scalar functions or the current function, plus prelude `print` and `assert` with scalar arguments |

Whole-program scalar bytecode accepts positional and named calls to
fixed-arity functions, including `/` and `*` parameter markers. The
compiler matches each parameter to an operand once. The VM still
evaluates operands in written order before doing conversions in
declaration order. A failed conversion points at the original operand.

```u
fn scale(x: float, /, *, factor: float, bias: float) -> float {
    x * factor + bias
}

let i = 2
assert(scale(i++, bias: i++, factor: i++) == 11.0)
assert(i == 5)
```

Operations on `any` slots are eligible while all values stay within the
scalar subset. The compiler resolves each name in lexical order and checks
prelude bindings before using a built-in operation. Default parameters,
variadics, generic functions, spreads and named built-in arguments still
require the interpreter.

When a binary operation supplies the only argument of a scalar function
with no other locals, the VM can test a leading comparison against a small
integer before creating a call frame. For example, given
`fn clip(x: float) -> float: if 1 < x: 1.0 else: x`, the call
`clip(score / scale)` computes the argument, applies its parameter
conversion and tests the condition. A branch returning the parameter
or a literal can skip the frame. A branch that needs more work runs in a
normal frame. Both paths keep nesting limits, return conversions and
source locations for errors.

Both compilers handle chains of ordering and equality comparisons. In
`0 <= sample < limit` the value of `sample` is evaluated once. The second
comparison runs only if the first succeeds. A false intermediate result
is returned unchanged, including a rich comparison result from a host.
The final comparison is returned without a truth test. Errors point to
the pair that failed. A chain containing `in` or `not in` requires the
interpreter.

```u
let i = 1
let inside = 0 < i++ < 3
assert(inside && i == 2)
let skipped = 5 < i < 1 / 0
assert(!skipped)
```

## Typed helpers in mixed programs

Automatic mode can run a numeric function as scalar bytecode even when
the surrounding program needs the interpreter. The same optimization
applies to exported functions called from Python. Here is a complete
example using Python's standard library. Save it as `weights.u`.

```u
use math

pub fn weightedOdds(n: int, scale: float) -> float {
    let total: float = 0.0
    for i in range(n) {
        if i % 2 == 0 { continue }
        total += i * scale
    }
    total
}

assert(weightedOdds(8, math.sqrt(0.25)) == 8.0)
```

Run `ulang run weights.u`. With the [Python extension](../crates/u-python-ext/README.md)
installed, the same file can be loaded once for repeated calls.

```python
import ulang

with ulang.load("weights.u") as module:
    assert module.weightedOdds(8, 0.5) == 8.0
    assert module.weightedOdds(6, 2.0) == 18.0
```

The function owns its cached instructions and source spans. Each call
gets fresh local slots, operands and iterators. Eligibility requires
a non-generic scalar signature with at most 16 fixed parameters.
A caller can omit defaults that are integer, float, boolean or unit
literals. Other omitted defaults run in a fresh invocation frame, where
they can read earlier arguments and update state. A straight-line
arithmetic function may use `any` when the current inputs and intermediate
results fit the scalar registers. A later call with tensors or user-defined
objects uses ordinary operator dispatch.
The body of a fully typed helper may use explicit scalar locals,
arithmetic, branches, `while`, early returns, and `for` over the built-in
`range` with a checked integer index that the body leaves unchanged.
Helpers with control flow stay interpreted if they capture outer bindings,
modify the loop index, recurse or call other functions. Keep Python and
tensor operations in the surrounding code.

A range loop whose only statement assigns a pure arithmetic expression
can keep its index, accumulator and other inputs in registers between
garbage collection checks. This works for ascending and descending
ranges. It preserves the order of floating-point operations, publishes
prior stores before a collection and uses the ordinary instruction path
if a value changes type or a checked operation fails.

```u
let total: float = 0.0
for i in range(8, 0, -2) { total += i * 0.5 }
assert(total == 10.0)
```

Straight-line arithmetic functions and lambdas can read scalar variables
from the enclosing scope. They look up the current values on every call.
The same callback can therefore see a new threshold or scale between
pulls. If a captured variable holds a Python object or a custom operator
needs to run, the interpreter handles that call.

```u
let cutoff = 1
let scale = 2
let scores = map(|x| x * scale, filter(|x| x > cutoff, [1, 2, 3, 4]))
assert(next(scores) == 4)
cutoff = 3
scale = 5
assert(collect(scores) == [20])
```

For native scalar inputs, `map` and `filter` can use that cached
arithmetic directly. Two-source `map` and tuple expressions over `zip`
advance two distinct cursors together only after checking both values.
Aliased cursors and unequal lengths use the ordinary left-to-right
pulls, including the errors requested by `strict: true`. For `sorted`,
`min` and `max`, a key such as `|row| row[-1]` can select a primitive
tuple field directly when all the parameter and result types match.

A straight-line arithmetic method can read primitive fields on `self`.
The plan remembers field names. It reads the current receiver after
evaluating the call arguments, so a saved method observes later field
updates even if the original variable is reassigned.

```u
class Layer {
    let weight: float = 0.5
    fn project(x: float, *, bias: float = 1.0) -> float: x * self.weight + bias
}
let layer = Layer()
let project = layer.project
let stream = (project(n) for n in range(2, 5))
assert(stream.next() == Some(2.0))
layer.weight = 2.0
layer = Layer()
assert(collect(stream) == [7.0, 9.0])
assert(layer.project(4, bias: 0.0) == 2.0)
```

The interpreter evaluates operands in source order before matching
positional or named values. A failed argument guard, changed type graph,
or insufficient nesting budget selects the ordinary call path. Once
loop execution starts, checked failures propagate with the original
call site, without repeating any work. Small straight-line arithmetic
functions can use a compact plan with at most 16 parameters, distinct
field inputs, captured bindings and intermediate results combined.

## Semantics and storage

Scalar bytecode uses local slots and an explicit stack of U calls. The
runtime publishes top-level variables as shared lexical cells and updates
them on every successful store. A function retained by an embedder sees
the latest value after the script exits, including after a later statement
fails. Loop bindings and local initializers are reset on each iteration.

The scalar compiler preserves the order of reads, calls, conversions and
writes. For example, `n += change()` snapshots `n` before calling
`change`, even if the function also writes `n`. A failed checked store
leaves earlier effects visible. The same arithmetic routines implement
checked integer overflow, exponentiation, division and mixed comparisons
in both engines. Floor division (`//`) rounds down and rejects a zero divisor.
The bitwise operators `&`, `|` and `^` evaluate both sides, including for
boolean pairs. Integer shifts require counts from 0 through 63. A left
shift that overflows reports an error before the destination is updated.
The VM accounts for expression and call nesting and retains source spans
for diagnostics and call sites.

## Numeric loops and comprehensions

Automatic mode also uses scalar registers for a single `for` clause with a name or a flat tuple of names. This applies to array comprehensions and generator expressions. The iterator still pulls one item at a time. The runtime checks each row, tests the filters in source order and evaluates the element only for accepted rows. Numeric captures are read from their current lexical cells.

```u
let scale = 0.5
let scores = (x * scale + bias for x, bias in zip([2, 3], [1, 2]))
scale = 2.0
assert(collect(scores) == [5.0, 8.0])
let squares = [i * i for i in range(6) if i % 2 == 1]
assert(squares == [1, 9, 25])
```

A flat tuple pattern can also unpack fixed-width native array rows. Scalar comparison chains and short-circuit tests stay in evaluation order, including when a later term would fail. For example, the division below runs only for a nonzero count.

```u
let rows = [[4, 2], [0, 0], [15, 3]]
let ratios = [amount / count for amount, count in rows if 0 < count <= 4]
assert(ratios == [2, 5])
assert(allOf(count == 0 || amount / count >= 2 for amount, count in rows))
```

An element can produce a flat array or tuple of one to 16 scalar fields. For example, the [Pocket Transformer](../examples/python-ai/pockets.u) pairs each item with a position before creating a tensor. Each accepted input produces a fresh row, with fields evaluated from left to right. A generator takes a snapshot of its outer array when opened, so later writes to that array leave the pending rows intact.

```u
let items = [3, 1, 4]
let tokens = [[i, item] for i, item in enumerate(items)]
let features = ((i, x * x, x * 0.5) for i, x in tokens)
tokens[0][1] = 7
assert(collect(features) == [(0, 9, 1.5), (1, 1, 0.5), (2, 16, 2.0)])
assert(tokens == [[0, 7], [1, 1], [2, 4]])
```

The width limit applies to this optimization. The interpreter handles larger rows, empty arrays and nested containers. An empty tuple `()` is the scalar unit value. A singleton tuple keeps its trailing comma and its tuple shape.

`sum` adds native numbers in order and checks for overflow before each step, even when a later item is a float. `anyOf` and `allOf` stop at the first decisive boolean. All three preserve the position of shared cursors. Dynamic dispatch handles host operations and can re-enter U without holding a borrow of the input cursor.

A `for` loop with a single assignment to an outer name can also run a numeric expression this way. Both `total = total + term` and `total += term` work. Rows may read captured native arrays or tuples at a signed index bound by the loop. Each indexed read checks the current length. Each successful row updates the original variable, so a callback that produces the next row sees the running total.

```u
fn product(x: float, y: float) -> float: x * y

let weights = [0.25, 0.5, 0.75]
let values = [4, 2, 8]
let total = 0.0
for i in range(len(values)) {
    total += product(weights[i], values[i])
}
let paired = sum(product(w, x) for w, x in zip(weights, values))
assert(total == 8.0 && paired == total)
```

An inline `if` or a call to a typed scalar helper can choose a different expression for each row. Only the selected branch runs. For example, zero never reaches the division in this helper.

```u
fn reciprocal(x: float) -> float {
    if x == 0 { return 0.0 }
    1.0 / x
}

let samples = [-2, 0, 2, 4]
let positive = [(if x > 0: x else: 0) for x in samples]
let weights = [reciprocal(x) for x in positive]
assert(weights == [0.0, 0.0, 0.5, 0.25])
```

The runtime can inline positional and named calls to immutable functions that use only their scalar parameters and literals. It checks arguments, conversions, intermediate results and the return type. Eligible helpers can use an `if` expression or an early return followed by a final expression. A return from an enclosing function inside a comprehension still exits that function.

Filters and result fields share the row's inputs. Each straight-line segment uses up to 16 registers including inputs and intermediate results. The whole row has a separate budget of 16 control-flow and expression steps, including comparison links, short-circuit operators, conditional branches, blocks and calls that need separate evaluation. More complex rows use the interpreter. A direct U method call or a saved bound method can run inside a row. Each call checks the current binding and method identity, then reads the receiver's fields. Replacing an object with one that overrides the method sends that row through ordinary evaluation. Mutable free-function bindings, user callbacks with side effects, nested clauses, dictionary comprehensions and multi-statement loop bodies stay interpreted.

If a row has an unexpected type or an operation fails, the interpreter evaluates the original expression on the **same item**. This preserves source locations and call frames. It never repeats an iterator pull or a committed store. Earlier rows remain visible after a failure. Switching to the interpreter or replacing the checked graph disables a suspended generator's cached instructions.

A loop such as `for i in range(n) { total += i * 0.5 }` can process several consecutive integers between garbage collection checks. U preserves the order of arithmetic operations, including operations in a small helper function. If a checked operation fails, the interpreter resumes at that item. Before a collection can run a callback, U publishes the current total and the position of the shared iterator.

### Clean labels and assign vocabulary IDs

```u
let raw = [" Snow Fox ", "GOAT", "snow fox", "", "  goat "]
let labels = [s.toTrimmed().toLowercase().toReplaced(" ", "_") for s in raw if s.contains("o")]
assert(labels == ["snow_fox", "snow_fox", "goat"])
let vocab: dict<str, int> = {}
let ids = [vocab.getOrInsert(label, vocab.len()) for label in labels]
let counts: dict<str, int> = {}
for label in labels {
    counts[label] = counts.get(label, 0) + 1
}
assert(ids == [0, 0, 1])
assert(counts["snow_fox"] == 2 && counts["goat"] == 1)
```

The filter above runs before lowercasing. The uppercase entry `"GOAT"` therefore drops out. A single input string can pass through `strip`, `lower`, `upper` and `replace`, with `contains`, `startswith` or `endswith` as predicates. The optimized path accepts up to 16 calls across the filters and output, with positional string literals as arguments. A user-defined method still runs through normal dispatch.

A single-clause comprehension can read a native dictionary with `get` or assign IDs with `getOrInsert` when the loop variable supplies the key. Defaults can be primitive literals or the current length of that same dictionary. U evaluates the default even on a hit. A generator inserts an entry only when it consumes the corresponding row. In the counting loop, U can combine the lookup, arithmetic and write when the live key and value contracts need no conversion. Other patterns, including defaults that call user code, keep normal evaluation order.

## Measuring the engines

From the repository root, build a release CLI and run the differential
tests and benchmark. The benchmark needs Python 3 and the standard library.

```sh
cargo build --locked --release -p u-cli
cargo test --locked -p u-runtime --test vm --test vm_calls --test vm_hybrid --test vm_iterations --test vm_loops
cargo test --locked -p u-runtime --test comprehension_parity
python scripts/bench-iter.py --arrays --cpu target/release/ulang
python scripts/bench-vm.py target/release/ulang
python scripts/bench-vm.py target/release/ulang --mixed
python scripts/bench-vm.py target/release/ulang --warm --size 250000 --engines bytecode python
python scripts/bench-vm.py target/release/ulang --conditional --warm --size 250000 --engines bytecode python
```

The script reports median wall time by default. On Unix, add `--cpu` to
measure child process CPU time. `--repeat` sets the sample count after one
discarded trial. `startup` runs a minimal program in a fresh process.
Ordinary samples include startup, checking and execution. Each workload
checks its computed answer. A wrong result aborts the benchmark.

`--warm` estimates the cost of a call using paired processes. Both run the
same workload function once, then one runs it five extra times. The
difference divided by five estimates one additional execution. The script
alternates run order. Increase `--size`, `--batch` or `--repeat` when results
are noisy. The Python comparison uses the Python executable running the
script. The recursive case calls `fib(12)` once per 400 requested iterations,
rounded down, with a minimum of one call.

`--conditional` selects two nonrecursive helpers. The threshold workload
returns zero for values below or at a limit and squares the excess above
it. The clip workload caps a floating-point score at one. Each workload
checks the sum across its input sequence.

`--mixed` reads weights from an array and calls a scalar transform in an
interpreted loop. It exercises the automatic helper optimization. Strict
bytecode intentionally rejects that combination. The benchmark measures
U control flow and scalar arithmetic. Python library, tensor and device
throughput require separate application benchmarks.

### Example measurements

This run used a Linux x86-64 cloud machine, Rust 1.100.1 release builds
and CPython 3.13.5. All times are medians of seven child CPU samples in
milliseconds. These are indicative results for the specified workloads.
Scheduling, hardware and unrelated development changes between builds can
affect the comparison. The last three columns in the first table use the
same release binary.

The first run used `--cpu --repeat 7` at the default size of 100,000.
The original column uses the CLI captured before the scalar VM work.

| Whole process | Original auto | Interpreter | Auto | Bytecode |
| --- | ---: | ---: | ---: | ---: |
| Integer while loop | 83.50 | 62.53 | 6.21 | 5.67 |
| Range and branches | 95.75 | 69.42 | 6.28 | 5.98 |
| Typed affine calls | 201.97 | 146.77 | 11.28 | 10.96 |
| Recursive Fibonacci | 131.34 | 97.21 | 10.78 | 10.48 |

In the same release build, `--mixed --cpu --repeat 7` measured 84.63 ms
in automatic mode and 173.79 ms in the interpreter.

The second run used `--cpu --repeat 7 --warm --size 250000 --engines bytecode python`.
Its minimal-process medians were 2.64 ms for U and 9.41 ms for CPython.
The table gives the estimated cost per additional workload invocation.

| Warm estimate | U bytecode | CPython |
| --- | ---: | ---: |
| Integer while loop | 7.68 | 10.82 |
| Range and branches | 8.73 | 11.12 |
| Typed affine calls | 22.71 | 13.20 |
| Recursive Fibonacci | 19.56 | 10.38 |

## Interpreted loops and data processing

Loops and comprehensions can reuse empty storage between rows. A captured
binding, reference or collector observer prevents reuse. Suspended generators
keep live environments in their cursor stack and detach any spare storage
from its parent. Checked binding metadata is reusable until the host replaces
the expression types. Unchecked bindings still derive their hints from the
current value.

An iterator snapshots an array, tuple, dictionary or string when opened.
An owned temporary can donate its storage. Shared nested containers are
copied independently, including when the host supplied the outer array.
References and objects inside the data retain their usual identity.

Run the following commands with one CLI path, or supply a second path to
compare two builds. Each process checks its result. On Unix, `--cpu` reports
child CPU time including startup and checking.

```sh
python scripts/bench-iter.py target/release/ulang --repeat 7 --cpu
python scripts/bench-iter.py target/release/ulang --arrays --size 100000 --repeat 7 --cpu
python scripts/bench-iter.py target/release/ulang --reductions --size 100000 --repeat 9 --cpu
python scripts/bench-iter.py target/release/ulang --rows --size 100000 --repeat 9 --cpu
```

`--reductions` measures native sums, predicate scans and unpacking a reusable batch of rows. `--rows` measures both producing and consuming rows. The scalar control, eager array and lazy tuple cases compute the same weighted sum of three features. The position and token case checks every pair. At the size shown, each batch case processes 200 batches of 500 inputs. Other sizes use complete batches of at most 500. The temporary row case builds one table with all the requested inputs. Each CLI gets one unmeasured trial per case. When comparing builds, the script rotates which CLI runs first.

These medians compare the preceding scalar-VM build with the subsequent
interpreter changes on the same machine. The float-array test processes 195
complete batches of 512 values, or 99,840 elements. It measures native U
operations and excludes Python imports and accelerator kernels.

| Whole process, 7 CPU samples | Before (ms) | After (ms) |
| --- | ---: | ---: |
| Filtered comprehension, 50,000 inputs | 47.15 | 32.01 |
| Generator and sum, 50,000 inputs | 44.82 | 31.28 |
| Unpack 50,000 temporary rows | 124.74 | 63.09 |
| Sum of float arrays | 15.47 | 9.71 |
| Maximum of float arrays | 8.13 | 7.97 |
| Indexed dot product | 121.28 | 91.37 |
| Dot product using zip | 132.58 | 72.98 |
| Streaming dot product | 111.46 | 66.49 |
| Affine map and sum | 80.01 | 40.54 |

### Reading a collection length

The prelude `len` can read a native array or dictionary directly. Reading
the length never stores or modifies its input. U resolves the callable
first, so an alias of the built-in keeps this behavior and an unrelated
function named `len` still receives an ordinary argument. For collections
known to contain flat primitive values, the runtime can also skip a
recursive depth check. Nested and dynamic collections keep that check.

This difference matters when assigning integer IDs to tokens. Each token
needs the vocabulary size even if `getOrInsert` finds an existing ID.

```u
let ids: dict<str, int> = {}
let tokens = ["bird", "fern", "bird", "oak"]
let encoded = [ids.getOrInsert(token, len(ids)) for token in tokens]
assert(encoded == [0, 1, 0, 2])
```

[The length benchmark](../scripts/bench-length.py) compares release builds
from before and after this optimization. Each number below is the median
process CPU time in milliseconds for **128 queries** over eleven runs on a
single AMD EPYC 9V74 CPU, after a warm-up. The runs alternate build order
and check every answer. The vocabulary row processes 64 new keys twice
each. Time excludes startup and collection construction.

| Workload | 256 entries before | After | 16,384 entries before | After |
| --- | ---: | ---: | ---: | ---: |
| `len` of an inferred integer array | 0.563 | 0.084 | 32.951 | 0.082 |
| `len` of a declared string-to-integer dictionary | 3.806 | 0.113 | 262.967 | 0.073 |
| Assign IDs with `getOrInsert` | 4.439 | 0.197 | 273.976 | 0.221 |
| Dictionary `.len()` method | 0.086 | 0.078 | 0.175 | 0.188 |

To repeat this comparison, supply a path to each Python-enabled CLI.
A single path measures one build.

```sh
python scripts/bench-length.py target/release/ulang --size 256 --repeat 11
python scripts/bench-length.py target/release/ulang --size 16384 --repeat 11
```

### Conditional numeric pipelines

Use `--pipelines` to compare one or more U executables with the Python interpreter running the script. The command below processes 128 batches of 512 values. Supply a second CLI path to compare two builds.

```sh
python scripts/bench-iter.py target/release/ulang --pipelines --size 65536 --repeat 9 --cpu
```

These Linux x86-64 measurements compare release builds before and after the change to conditional row evaluation, alongside CPython 3.13.5. The table shows median child CPU time in milliseconds over nine runs after one discarded trial. The script rotates execution order. Each run includes process startup, U source checking where applicable, input construction, the full computation and an exact result check.

| Pipeline | U auto before | U auto after | CPython |
| --- | ---: | ---: | ---: |
| Affine array control | 11.57 | 11.62 | 14.21 |
| Inline ReLU | 28.34 | 11.51 | 13.20 |
| ReLU helper, array | 40.81 | 16.18 | 13.90 |
| ReLU helper, generator | 40.83 | 16.85 | 17.26 |
| ReLU helper, loop | 55.14 | 14.10 | 15.57 |
| Clipped array | 45.02 | 17.36 | 18.85 |
| Piecewise loss, generator | 49.68 | 24.24 | 19.04 |

ReLU keeps positive values and replaces the rest with zero. The clipped array limits values to the interval from −2 to 2. The piecewise loss is quadratic near zero and linear outside that region. Each workload reduces its outputs to a sum. In this sample CPython finished the ReLU helper array and piecewise loss more quickly. Results depend on machine load, batch size and input distribution. Tensor kernels and Python imports have [separate benchmarks](benchmarks-ml.md).

### Function and method dispatch

The [dispatch benchmark](../scripts/bench-iter.py) calls an affine
function 50,000 times and checks the accumulated result. The method forms
read a weight from a field. The saved form looks up the method once at
the start. The other method forms repeat the lookup on each iteration.

```sh
python scripts/bench-iter.py target/release/ulang --calls --size 50000 --repeat 13 --cpu
```

This Linux sample compares two U 0.2 development builds immediately
before and after adding named scalar calls, dynamic scalar guards and
method plans. Each column gives the median of three runs of the command,
with 13 whole-process CPU samples per run. The two builds ran in
alternating order on one AMD EPYC 9V74 logical CPU. Times include
startup, parsing and checking.

| Call in the loop | Before (ms) | After (ms) |
| --- | ---: | ---: |
| Positional scalar helper | 9.80 | 9.25 |
| Named scalar helper | 57.96 | 8.38 |
| Helper with `any` parameters | 75.24 | 10.19 |
| Saved bound method | 68.34 | 13.45 |
| Method lookup and call | 71.71 | 15.84 |
| Method using a default | 75.80 | 14.88 |
| Named method call | 84.70 | 15.41 |

The positional helper already used a scalar plan. Its small difference
falls within the variation across runs. For the defaulted method, the
three medians ranged from 70.72 to 104.62 ms before and 14.03 to 18.24 ms
after. Methods that call Python, mutate fields or run arbitrary defaults
still pay the cost of ordinary invocation.

### Repeated calls from mixed U and Python

On Linux with a compatible CPython development environment, build the CLI
and local extension together. Omit `--host-library` to measure only the CLI.
The optional extension must be built for the Python running the benchmark.

```sh
cargo build --locked --release -p u-cli -p u-python-ext
python scripts/bench-kernels.py target/release/ulang --cpu --host-library target/release/lib_ulang.so
```

Each sample calls a typed function 128 times with an input of 512.
The CLI measurements include startup, checking, importing `math` and
computing the scaling factor. The Python host loads a checked module
once, then times repeated calls through its export. Each column reports
the median CPU time over seven trials after one warm-up, in milliseconds.
The two builds bracket the change that lets the scalar VM handle loops
in interpreted programs. The interpreter column uses the later build.

| Function | Auto CLI before | Auto CLI after | Interpreter CLI | Warm host before | Warm host after |
| --- | ---: | ---: | ---: | ---: | ---: |
| While | 66.18 | 17.55 | 65.28 | 49.79 | 3.13 |
| Range | 52.39 | 17.09 | 48.85 | 38.41 | 2.25 |
| Filter and branch | 90.02 | 18.85 | 95.31 | 58.60 | 4.28 |
| Early return | 48.66 | 18.61 | 51.53 | 35.21 | 2.51 |
