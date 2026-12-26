# Comparing U with CPython

If Python already drives a training pipeline, start by measuring one piece of preprocessing at a time. A call per token, a call per batch and an entire model step can have very different costs. The following checks all compare outputs before reporting times.

| Question | Tool | Included in the timing |
| --- | --- | --- |
| Should a loop or transform move into a U function? | [Language benchmark](../scripts/bench-language.py) | A Python call to a warm U export and a scalar result, with the bulk data already on the side that uses it |
| How expensive is returning complete ID windows and masks? | [Token packing](benchmarks-ml.md#compare-token-stream-packing) | Streaming input, computing the batches and returning Python lists |
| What if U drives PyTorch directly? | [CPU tensor benchmark](benchmarks-ml.md) | Inference or training steps using the same PyTorch kernels in one process |
| How fast is a whole script? | [VM benchmark](vm.md) | Separate processes, with an optional estimate of warm code cost |

## Run the language benchmark

Install the [U wheel](../crates/u-python-ext/README.md) built from this checkout in a CPython 3.13 or 3.14 environment. The benchmark needs only that wheel and the standard library. Run it from the source root.

```sh
python -I scripts/bench-language.py --quick
python -I scripts/bench-language.py
python -I scripts/bench-language.py --json > paired.json
python -I scripts/bench-language.py --case word_frequency --case vocabulary_ids --size 16384 --pairs 24
```

The quick check uses 127 items and two pairs for correctness. For timing, keep the machine idle, use a release build and repeat the full run. On Linux you can prefix each command with `taskset -c 2` if CPU 2 is available. Run one interpreter at a time. The `-I` flag ignores `PYTHONPATH`. Omit it if you deliberately select a local wheel installation that way.

The default run uses 8,192 items. Choose a size between 1 and 65,536 and an even number of pairs. Both functions receive one integer and return one number. The Python implementation uses the corresponding Python loops, built-ins and comprehensions. The U implementation uses `ulang.compile` and [automatic engine selection](vm.md). No U benchmark function calls Python. The host compiles each version once and creates input arrays, strings and pairs before starting the clock.

| Cases | What each call does |
| --- | --- |
| `scalar_call` | Return the argument unchanged. Start with 256 calls in the same Python loop on each side and report time per call. |
| `integer_loop_int`, `integer_loop_any`, `while_loop_int` | Accumulate over a range or advance a counter. The first two differ in U's type annotations. |
| `float_loop`, `float_helper` | Add an affine expression inline or through a helper in the same language. |
| `append_list`, `list_comprehension`, `repeat_mask` | Allocate and discard a list of squares or a repeated boolean mask. |
| `generator_sum`, `map_filter_sum`, `captured_map_filter` | Filter and sum squares lazily. The third case captures a local threshold. |
| `dot_index`, `dot_zip` | Multiply and sum two native lists of exact binary fractions. |
| `sort_by_field` | Stable descending sort of pairs with many tied keys. |
| `split_words`, `word_frequency`, `split_and_count`, `vocabulary_ids` | Split text, count pre-split or newly split tokens with `get`, or assign vocabulary IDs with U’s `getOrInsert` and Python’s `setdefault`. |
| `normalize_labels` | Strip whitespace, lowercase and replace spaces in labels that include accented text. |

`word_frequency` and `vocabulary_ids` make repeated passes over the same tokens. CPython can reuse cached string hashes on those passes. `split_and_count` starts with the full string and includes creating and hashing fresh tokens.

Collection workloads compute a small summary inside the timer. Separate calls return the complete collections before and after the run. The driver checks every element, type and position, including dictionary order. It compares floats by their hexadecimal representations. Native semantics such as U’s snapshot iteration still apply. The benchmark uses values that fit signed 64-bit arithmetic.

## Interpret the numbers

Each pass shuffles case order with a reproducible seed. The driver discards two warmups and measures 12 pairs using process CPU time. Each case alternates which implementation goes first. The JSON records both times and the order for every pair, the interpreter version, CPU affinity where available, and hashes of the benchmark script and the native extension.

Except for `scalar_call`, each timer starts with a single call. If either side takes less than eight reported clock ticks, the driver doubles the calls for both sides and repeats that case from its first warmup. Batched timings include the same Python dispatch loop on both sides. The JSON stores the total nanoseconds for each batch and its `calls_per_timer`. The summary reports time per call.

Read the median paired **U/Python** ratio for each task. At 2.0, U used twice as much CPU time as Python. At 0.8, U used 20% less. Quartiles show the middle half of the observed ratios. If that interval crosses one, repeat the measurement before treating a small difference as meaningful. The reported ratio can differ from dividing the two median times.

The `scalar_call` control includes Python loop overhead and the cost of invoking a U export. Do not subtract it from other rows. A U helper called from U takes another path. Likewise, a warmed export cannot predict process startup, GPU throughput or what a vectorized NumPy implementation would cost. Compare a real batch before changing the language boundary in a production pipeline.

## Practical boundaries

* Keep Python in charge of an existing `asyncio` loop. It can await a coroutine returned through U. Starting another loop with `python.runAsync` inside one that is already running raises an error.
* A live U callback belongs to its loading thread. Use [workers](../crates/u-python-ext/README.md) for independent owners in other threads or processes. Ordinary importable Python functions are often simpler to share.
* Python has arbitrary-precision integers and allows hashable tuples as dictionary keys. Native U uses checked 64-bit integers and [restricted key types](collections.md). Use `float(correct) / total` for an accuracy ratio, since dividing two U integers returns an integer.
* For a cancellation-sensitive sum, choose an algorithm explicitly. With `[1e16, 1.0, -1e16]` and start `0.0`, U's left fold returns `0.0`. CPython 3.13 and 3.14 on x86-64 Linux returned `1.0` in our checks. Calling Python's `math.fsum` from U also gives `1.0`. This example does not describe PyTorch reductions.
* Use Python if a debugger must step through every line of a function with Python tracing hooks. U exposes signatures and source diagnostics, but its body runs in the U runtime.
