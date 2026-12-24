# Python from U

Import a Python module, submodule or member by name. Values keep their Python behavior unless they are one of the built-in types listed below. You can call functions, methods, classes and other callable objects with positional and keyword arguments.

```u
use statistics as stats
use math.sqrt
use builtins
use python

let roots = python.list(builtins.map(sqrt, [1, 4, 9]))
assert(stats.mean(roots) == 2.0)
print(builtins.sorted(roots, reverse: true))
```

The [local adapter](../../examples/python-local/main.u) uses a sibling `.py` file and an optional `.ui`. The [standard library example](../../examples/python-stdlib/main.u) registers a U function with SQLite and sends a data class through JSON. The [scientific example](../../examples/python-scientific/main.u) uses NumPy, pandas and SciPy. The [neural network examples](../../examples/python-pytorch/README.md) use ordinary package APIs, including autograd, a dataset and a custom model. The language and bridge contain no package registry.

## Select an environment

The default CLI embeds the CPython linked when `u-python` was built. `ulang python-info` shows that version, the executable, prefix and import paths. For execution, the first available choice wins.

1. `--python-env DIR` on `run` or `test`.
2. The active `VIRTUAL_ENV`.
3. The closest ancestor `.venv` with `pyvenv.cfg`, starting at the script.
4. A `.venv` in the working directory.
5. The embedded interpreter's default import path.

A virtual environment must match the embedded CPython major and minor version. A mismatched environment is diagnosed. To change interpreter versions, rebuild with `PYO3_PYTHON=/path/to/python cargo build -p u-cli`. A single embedded process uses one environment. Each `ulang test` file runs in its own process.

U adds the entry script's directory and the project's `src` directory to the search path. An imported U module can also load a sibling Python adapter from its own directory. The process caches imports by dotted name, so use distinct package names for unrelated adapters. U honors the environment's `include-system-site-packages` setting, and processes editable installations in the selected environment. It sets `sys.argv` to the entry file and the arguments following `--`. Ordinary Python import rules and `sys.modules` caching still apply.

Running Python dependencies or processing `.pth` files can execute arbitrary code. Use trusted environments. Static `check` and `fmt` never import Python. Editor inspection runs in a separate process and requires opt-in. See the [extension settings](../../editors/vscode-u/README.md).

## Values, identity and mutation

| Python value | U representation |
| --- | --- |
| `None` | Unit `()`. The U enum variant `None` belongs to `Option`. |
| Exact `bool`, signed 64-bit `int`, `float`, UTF-8 `str` | Corresponding U primitive |
| Exact `list`, `tuple`, `dict` with supported keys | Converted U array, tuple or dictionary |
| Integer outside the U range | Python handle, retaining every digit |
| Built-in subclass, array scalar, tensor, custom numeric, iterator or other object | Python handle with its own protocols |
| Cyclic, multiply referenced or unsupported Python container graph | The original Python handle |

A native container annotation such as `[(str, int)]` requests a by-value snapshot. A Python sampler can pass the same tuple twice, and both occurrences count as rows. Repeated mutable containers become independent U values. Tensor leaves still point to the original tensors and retain their gradients. A cyclic graph, incompatible dictionary key or over-budget expansion cannot satisfy this contract. Keep `any` for an aliased Python graph whose object identity matters. This distinction also applies to explicit handles from `python.keep`.

When a Python callback fails a type check, the diagnostic can point to the argument and a nested position such as `records[2][1]`. Native contracts do not invoke arbitrary numeric conversion hooks. To accept a wider range of host scalars, use `any` and an explicit conversion inside the function.

An explicit U primitive annotation can read the underlying value of a Python built-in subclass. For example, a `float` parameter accepts a genuine Python `float` subclass. An `any` parameter preserves that same object's identity and methods. This conversion uses built-in storage and never calls user-defined `__float__`, `__index__` or `__str__` hooks. A boolean remains a boolean.

U arrays, tuples and dictionaries become Python lists, tuples and dictionaries. Values converted by copy do not share later mutations. Keys must be U integers, booleans or strings. When a pair of distinct U keys would collapse in a Python dictionary, such as `true` and `1`, conversion reports an error. Dereference U references before passing them across the bridge.

The conversion depth limit is 64 and the traversal budget is one million values. A Python graph outside the budget remains opaque. A U argument graph outside the budget reports a conversion error. For large data, keep the data in the library and transfer just the necessary results.

Use `python.keep` for identity-sensitive objects and `python.convert` to request the usual conversion later. `python.call_raw`, `python.get_raw` and `python.item_raw` retain a result before it could be copied.

```u
use python
use builtins

let values = python.call_raw(builtins.list, [1, 2, 3])
values[1] = 7
values.append(9)
assert(python.convert(values) == [1, 7, 3, 9])

let graph = python.keep({"values": [3]})
python.item_raw(graph, "values").append(4)
assert(graph["values"] == [3, 4])
```

For results that need to stay in Python, `python.invoke_raw` expands a sequence and mapping, and `python.try_call_raw` returns a status and the retained result or exception. Use `python.iter_raw` to retain each element of a stream lazily. `python.context_raw` retains the value returned by a context manager's `__enter__`.

```u
use contextlib
use python

let rows = python.keep([[1], [2]])
for row in python.iter_raw(rows) { row.append(0) }
with python.context_raw(contextlib.nullcontext(rows)) as data {
    data.append([3, 0])
}
assert(python.convert(rows) == [[1, 0], [2, 0], [3, 0]])
```

### Explicit conversions

Call `int(obj)`, `float(obj)`, `bool(obj)`, `str(obj)` or `abs(obj)` to request the corresponding Python behavior of a live object. Each call can execute user code or raise a Python exception. A primitive annotation alone never calls the object's conversion hooks. An explicit integer result must fit a U `int`. To keep larger integers in Python, call `builtins.int`.

```u
use builtins
use fractions.Fraction

let ratio = Fraction(-3, 2)
assert(int(ratio) == -1 && float(ratio) == -1.5)
assert(str(abs(ratio)) == "3/2")
let octets = builtins.bytes([102, 102])
assert(int(octets, base: 16) == 255)
let big = builtins.int("9223372036854775809")
assert(str(big + 1) == "9223372036854775810")
```

Converting a tensor to a U number extracts a scalar and can synchronize the device. Use this for reporting. Keep values involved in the loss as tensors until after backpropagation. The absolute value operation preserves the graph.

```u scientific
use torch
let error = torch.tensor([-0.5, 0.0, 0.75], requires_grad: true)
let loss = abs(error).sum()
loss.backward()
assert(error.grad.tolist() == [-1.0, 0.0, 1.0])
assert(float(loss.detach()) == 1.25)
```

### Write through a Python container

For a nested assignment, U keeps the Python containers along the path to the destination. Ordinary reads still follow the conversion table. In the example below, `previous` is an independent snapshot, while the assignment updates the live Python dictionary.

```u
use types

let optimizer = types.SimpleNamespace(param_groups: [{"lr": 0.5}])
let previous = optimizer.param_groups
optimizer.param_groups[0]["lr"] *= 0.25
assert(optimizer.param_groups[0]["lr"] == 0.125)
assert(previous[0]["lr"] == 0.5)
```

This also works for `frame.attrs["unit"] = "cm"` on a pandas DataFrame. Each receiver and subscript expression is evaluated once, before the right-hand side. A compound assignment reads the old value, applies the ordinary binary operator and writes back the result. It does not request an in-place tensor operation.

* Calls are value boundaries. For a function returning a Python list or dictionary, use `python.call_raw` if you need to mutate the returned object. For a mutating method such as `append` on a nested list, first retain the list with `python.get_raw` or `python.item_raw`.
* An explicit `.ui` declaration of a native array, tuple or dictionary property asks U for a converted value. To change that property, retrieve its Python handle with `python.get_raw(obj, "rows")` or assign an edited copy back to a writable property.
* Python controls the object each lookup returns. For instance, a Python list slice still creates its own list.

## Calls, operators and iteration

* `use package.submodule as alias` imports a submodule or an exported member. `use package.{a, b as c}` imports several names. Without an interface, `use package.*` fills otherwise unknown names from `__all__` or, when absent, the public module names. Existing bindings and prelude functions keep their meaning. With a `.ui` interface, the wildcard introduces [ordinary bindings](../../docs/type-system.md#host-libraries-and-interfaces) for the declared names, even when Python's `__all__` differs.
* `python.import_module(path)` accepts a computed name. `python.invoke(function, args, kwargs)` expands an argument collection and dictionary, including keys that are reserved words in U. `python.get` and `python.set_attr` work with computed attribute names.
* At a call site, `...args` expands an iterable into positional arguments. `...:options` expands a string-keyed dictionary or Python mapping in key order. Duplicate names are an error. Expanding a retained Python mapping preserves its nested Python containers. For the same behavior with positional arguments, use `...python.iter_raw(args)`.
* `v[i]`, `v[i, j]`, `v[:, 1:5:2]` and assignment dispatch to Python item access. Inside subscripts, `v[..., -1]` selects the last index on the final axis and `v[:, (), :]` passes Python's `None` to insert an axis. Use `python.Ellipsis` when passing the ellipsis object as a value. `python.slice` and `python.slice_range` create slices as values.
* A Python index can contain a U callback. For example, pandas invokes the [row selector](../../examples/python-scientific/main.u) in `table.loc[high_total, "total"]` with the current DataFrame. Reads and writes both use the active interpreter for these callbacks.
* Arithmetic, reflected arithmetic, `@`, `**`, `//`, shifts, bitwise operations and rich comparisons preserve the host result. A comparison can return a mask. If the library rejects the truth value of a whole array, reduce it explicitly or select a scalar. Use `(v > 0) & ~(v == 2)` for an elementwise mask. `len(v)`, loops and conditionals use the corresponding host protocols.
* `key in object` and `key not in object` use Python's containment protocol for Python handles, including `__contains__` and Python's iterator fallback. U dictionaries test keys. See [U membership](../../docs/grammar.md#expressions-and-calls).
* `python.next(it)` propagates `StopIteration`. `python.next(it, default)` supplies a default. `python.try_next(it)` returns a pair, distinguishing a yielded `None` from the end of the stream.

```u
use python
use itertools
use builtins

let args = [[1, 3, 2]]
let options = python.keep({"reverse": true})
assert(builtins.sorted(...args, ...:options) == [3, 2, 1])

let numbers = range(1, 1000000000)
let first = python.list(itertools.islice(numbers, 3))
assert(first == [1, 2, 3])
assert(numbers.next() == Some(4))

let once = python.iter([()])
assert(python.try_next(once) == (true, ()))
assert(python.try_next(once) == (false, ()))
```

U's `map` and `filter` accept Python callables and iterables. Python consumers can also pull from their U results. For a file-like object, `iter(source.readline, "")` reads through the end of the file. A blank line still contains a newline until `strip` removes it.

```u
use io
use python

let source = io.StringIO("  CAT  \n\n Owl\n")
let lines = iter(source.readline, "")
let normalized = map(|line: str| line.strip().lower(), lines)
let labels = filter((), normalized)
assert(source.tell() == 0)
assert(next(labels) == "cat")
assert(python.list(labels) == ["owl"])
assert(next(labels, "end") == "end")
```

The U prelude's `next(cursor)` calls a Python iterator's `__next__` directly and reports exhaustion as a native U error. To catch Python's `StopIteration`, use `python.next(cursor)`. A fallback handles exhaustion only. In `iter(read, stop)`, a `StopIteration` raised by `read` also ends the stream. Other Python exceptions from the source or callback propagate with their original identity.

When passing a Python object to a U `Iterator<T>` parameter, supply an iterator such as `iter(rows)`. The bridge checks for Python's iterator slot without calling `iter` or reading a row. It checks the element type on each pull. A list or a class defining only `__iter__` needs an explicit `iter` call first.

Classes that implement U's `Iterator<T>` or `Iterable<T>` can be passed directly to Python functions that consume a stream. A U iterator advances once per item, and a U iterable can produce a fresh iterator each time. Python can also call a U instance that implements `fn` while using its other protocols.

```u
use python
use itertools

class Counter { let n = 0 }
impl Iterator<int> for Counter {
    fn next() -> Option<int> {
        self.n++
        if self.n < 4: Some(self.n) else: None
    }
}
let source = Counter()
assert(python.list(itertools.islice(source, 2)) == [1, 2])
assert(python.next(source) == 3)
assert(python.try_next(source) == (false, ()))
```

## Handling exceptions

Use a U `try` expression to protect a block of operations. A typed `except` clause matches a Python exception class or a flat tuple of classes. Subclasses match as well. The bound value is the original Python exception with its attributes and traceback.

```u
use json
use operator
use sys

let finished = false
let count = try {
    json.loads("{bad}")["count"]
} except json.JSONDecodeError as error {
    assert(error.lineno == 1)
    assert(operator.is_(sys.exception(), error))
    0
} finally {
    finished = true
}
assert(count == 0)
assert(finished)
```

Use `except builtins.Exception` after `use builtins` to handle ordinary Python failures while letting `KeyboardInterrupt` and `SystemExit` propagate. An unqualified `except as error` catches all of these as well as native U failures. A native failure binds its message as a U string. A `finally` block runs on success, failure and early return.

Inside a handler for a Python error, Python logging, `sys.exception()` and `traceback.format_exc()` see the current exception. Nested handlers restore the previous one. A `finally` block sees the exception still propagating through it. A replacement Python exception retains the preceding one in `__context__`, following Python's chaining rules.

Use `raise` inside a handler to propagate the captured failure. The original traceback survives nested handlers and cleanup. You can also raise a Python exception instance such as `raise builtins.ValueError("invalid batch size")` or a Python exception class with a zero-argument constructor.

`python.try_call` returns a pair. On success it contains `true` and the result, including `()` for Python `None`. On failure it contains `false` and the original Python exception. It catches subclasses of Python `Exception`, allowing `KeyboardInterrupt` and `SystemExit` to propagate. Only the call itself is protected. A failure while evaluating the callable or its arguments still propagates.

```u
use json
use python

let decoded = python.try_call(json.loads, "{bad}")
assert(!decoded[0])
assert(python.isinstance(decoded[1], json.JSONDecodeError))
print(decoded[1].msg)
```

A Python exception that travels through a U callback back into Python keeps its type, identity and traceback. This lets a Python caller catch its own exception classes. Failures originating in a U callback become Python `RuntimeError` instances with a U source location.

## Callbacks, Python classes and contexts

U functions, closures, bound methods, callable instances, constructors and native iterators can be passed to Python. A callback retains the original interpreter's lexical bindings, project resolution, foreign loaders and module caches. Arguments re-enter U with normal parameter checks. Python can access U instance fields and methods and use `__len__`, `__getitem__`, `__setitem__` and `__iter__` when defined.

A declared U special method can also participate in Python's operator dispatch. For example, Python's `operator.index(value)` uses `fn __index__() -> int`, and a Python `with` block uses `__enter__` and `__exit__`. The [Python host guide](../../crates/u-python-ext/README.md#use-u-objects-with-python-operators) shows how to implement a matrix operation that keeps PyTorch gradients. Define all methods before handing the object to Python.

Python's `inspect.signature` can read U parameter names and type annotations on functions, bound methods, callable objects and constructors. This enables libraries such as SciPy to infer how many parameters a model accepts. Primitive annotations use Python types, U-specific types use strings, and `any` leaves the annotation empty. A default appears as `Ellipsis` so inspection never runs a U expression. U evaluates the default when the argument is omitted.

Python also sees the U call conventions. Parameters before `/` are positional only. A bare `*` or a variadic `*values` marks subsequent parameters as keyword only. In `*values: int` and `**extra: int`, the annotation applies to each supplied argument. U collects the values into an array and a string-keyed dictionary. Python can check the argument layout with `Signature.bind` before calling U.

```u
use python
use inspect

fn score(first: int, /, *values: int, scale: int, **extra: int) -> int {
    let total = first
    for value in values { total += value }
    total * scale + extra["offset"]
}
let callback = python.keep(score)
let bound = inspect.signature(callback).bind(1, 2, 3, scale: 6, offset: 6)
assert(bound.arguments["values"] == (2, 3))
assert(callback(...bound.args, ...:bound.kwargs) == 42)
```

A keyword such as `lambda` can be a U parameter name even when Python reserves it. If Python cannot express a name in its declared position, inspection reports `(*args, **kwargs)` with the original return annotation. Supply the exact keyword through a mapping.

For callbacks that modify Python-owned lists or dictionaries, wrap the U callable in `python.callback_raw`. Each positional and keyword argument arrives as a Python handle, including numbers and strings. Accept them as `any` and use `python.convert` for individual values that need U conversion.

```u
use python
use operator

fn record(values: any, score: any) -> any {
    values.append(score)
    values
}
let history = python.keep([4])
let callback = python.callback_raw(record)
let attempt = python.try_call_raw(callback, history, score: 9)
assert(attempt[0])
assert(operator.is_(attempt[1], history))
assert(python.convert(history) == [4, 9])
```

To forward inputs to another callable, use `target(...args, ...:options)`. Wrap the forwarding function with `python.callback_raw` to preserve aliased Python inputs. To preserve an exact list or dictionary returned by the target as well, use `python.call_raw(target, ...args, ...:options)` inside the forwarding function.

When a Python library retains a U function, bound method, constructor, instance or iterator, the same U value resolves to the same live Python object in that interpreter. Passing a bound method again can unregister a hook. The bridge holds a weak reference to that wrapper. If the library keeps only a weak reference, hold the result of `python.keep(callback)` in U until the registration ends.

Python libraries can attach metadata such as a registration flag to a U function or bound method. The metadata lives in the Python wrapper's `__dict__` and expires with the wrapper. The bridge reserves double-underscore names for Python protocols and U signatures. Callable U instances still use their declared fields. Both `copy.copy` and `copy.deepcopy` of a U function or bound method share the same callback, captured values and owning interpreter thread.

For PyTorch checkpoints, save the model, optimizer and scheduler `state_dict()` values and recreate the U functions and hooks when restoring. Schedulers such as `LambdaLR` can include the callback's Python metadata, so keep it suitable for checkpoint storage. A live U callback cannot be pickled.

```u
use python
use collections.UserList

fn score(items: any, factor: int) -> int: items[1] * factor
let Scored = python.subclass("Scored", UserList, {"score": score})
let values = Scored([2, 7])
assert(python.isinstance(values, UserList))
assert(values.score(factor: 6) == 42)
```

`python.subclass` creates a Python class using one base or a sequence of bases. Pass a mapping of method names to callables. Each method receives the bound Python instance as its first argument. If overriding `__init__`, explicitly initialize the base when it requires initialization.

### Supply a Python function to an inspection tool

Ordinary U callbacks already report their signatures to `inspect.signature`. Use `python.as_function` when a tool also needs a real Python function and examines `__code__`. The adapter keeps the formal parameter names, positional and keyword rules, annotations and return type. U still computes omitted defaults at each call. It requires an inspectable callable with Python-compatible parameter names. Unrepresentable keyword signatures use the bridge's generic forwarding signature. A reserved positional-only name in a synthetic Python signature raises `ValueError`.

```u
use python
use inspect

fn predict(x: int, /, bias: int = 1, *, scale: int = 2) -> int: x * scale + bias
let adapted = python.as_function(predict)
assert(inspect.isfunction(adapted))
assert(adapted.__code__.co_argcount == 2)
assert(adapted.__code__.co_kwonlyargcount == 1)
assert(adapted(4, scale: 3) == 13)
```

To give a tracer or callback consumer just the inputs it should supply, pass `inputs` in declaration order. Each selected name becomes a required Python argument and keeps its annotation and calling convention. Use `bind` for fixed values. Omit the remaining optional arguments to let U compute their defaults on each call.

```u
use python

fn predict(x: int, /, bias: int = 1, *, scale: int = 2) -> int: x * scale + bias
let tuned = python.as_function(predict, inputs: ("x",), bind: {"scale": 3})
assert(tuned.__code__.co_argcount == 1)
assert(tuned.__code__.co_kwonlyargcount == 0)
assert(tuned(4) == 13)
let dynamic = python.as_function(predict, inputs: ["x", "scale"])
assert(dynamic(4, scale: 5) == 21)
let ready = python.as_function(predict, inputs: [], bind: {"x": 5})
assert(ready() == 11)
```

* Use an array or tuple of unique parameter names. Use `[]` for no inputs. U's `()` passes Python's `None`, which leaves the original signature intact.
* Each required parameter needs a place in either `inputs` or `bind`. Supply `bind` only with `inputs`. A positional-only argument can be bound by its declared name. Supply any preceding positional-only defaults too, since Python cannot skip a positional slot and fill a later positional-only one.
* Selection requires fixed parameters. For a callback with `*args` or `**kwargs`, use the original form without options.

An adapter still calls U on its owning thread. Calling `inspect.unwrap` stops at the generated function. See [tracing a model](../../examples/python-pytorch/README.md#trace-a-u-model-with-pytorch-fx) for an example that captures tensor operations.

### Enter Python contexts

Use `with manager as value { ... }` to enter a Python context. The binding is optional. Binding a U object returned by Python recovers the object in its owning interpreter, including inside tuples and lists. An object owned by a different interpreter raises a Python `TypeError` at the binding. If there is no binding, U skips conversion. A successful entry is paired with an exit even on `return`, `break`, `continue` or a failed binding. On errors the manager receives the Python exception or a `RuntimeError` for a U failure. A truthy exit result suppresses the error. Nested managers exit in reverse order.

```u
use python
use contextlib
use asyncio
use builtins

let reached = false
with contextlib.suppress(builtins.ValueError) {
    builtins.int("invalid")
    reached = true
}
assert(!reached)

let value = python.with_context(contextlib.nullcontext(41), |n: int| n + 1)
assert(value == 42)
let result = python.run_async(asyncio.sleep(0.0, result: 7))
assert(result == 7)
```

Group managers inside parentheses to combine contexts for one computation. Each successful entry is unwound in reverse order. You can use the value from an earlier manager when constructing a later one.

```u scientific
use torch

let x = torch.ones((3, 3))
with (
    torch.inference_mode(),
    torch.autocast(device_type: "cpu", dtype: torch.bfloat16),
) {
    let product = x @ x
    assert(product.dtype == torch.bfloat16)
    assert(!torch.is_grad_enabled())
}
assert((x @ x).dtype == torch.float32)
assert(torch.is_grad_enabled())
```

`python.with_context` passes the entered value to the callback and runs the manager's exit logic even on errors. `python.run_async` uses `asyncio.run` and requires a thread without an already running event loop.

**Lifetime matters.** Invoke U callbacks on the original interpreter thread while that interpreter is alive. A callback on another thread or after shutdown raises a Python error. Use zero workers when handing a live callback to a data loader. From a Python host, [`ulang.WorkerFunction`](../../crates/u-python-ext/README.md#run-in-data-workers) lets spawned workers load their own U code. A live handle cannot be serialized across processes. A Python exception carries its type, message and available traceback into the U source diagnostic.

## Picking a label from a model

Keep class names in a U array and use an integer scalar from the model to select a label. In the example below `scores` is a Python tensor. The index stays on the Python side until U needs a sequence position.

```u scientific
use torch

let labels = ["green", "red", "blue"]
let scores = torch.tensor([0.2, 0.9, 0.1])
assert(labels[scores.argmax()] == "red")
let batch, ...spatial, channels = torch.zeros(2, 4, 6, 3).shape
assert(batch == 2 && spatial == [4, 6] && channels == 3)
```

U accepts Python's exact `__index__` protocol for native array, string and tuple positions and slice bounds, array insertion and removal, `range` and the starting value of `enumerate`. It rejects floats, objects with only `__int__` and values outside the signed 64-bit range. A failing hook propagates its Python exception. Reading an accelerator scalar can synchronize the device. For large predictions keep indices in the tensor library and transfer a batch together. Ordinary `int` parameters and dictionary keys keep their existing type rules. Use `operator.index(value)` to request an explicit lossless conversion.

## Annotating imported classes

Use the name from an explicit import when a function needs a specific host class. A class imported on its own works too.

```u
use datetime as dt
use datetime.date as Day

fn first_day(value: dt.date) -> Day: value.replace(day: 1)
let start = first_day(dt.datetime(2026, 4, 27))
assert(start.day == 1 && start.month == 4)
```

The same rule covers `torch.Tensor`, `torch.nn.Module` and `np.ndarray`. See the [Transformer](../../examples/python-ai/transformer.u) and [batch collation](../../examples/python-host/tickets.u) examples. A `torch.nn.Parameter` passes a `torch.Tensor` check and keeps its autograd history. An unrelated array fails at the boundary. Shape, device and dtype are separate properties. Check them in the model when required.

Without a `.ui` declaration the checker knows which names came from explicit imports. It does not run Python to discover members or infer an unknown class hierarchy. At runtime the Python bridge checks the actual class and its bases by identity. Checking the annotation does not run `__instancecheck__`, descriptors or module `__getattr__`. For lazily exposed classes, import the class explicitly so the normal import resolves it. Virtual subclasses registered with an ABC and typing expressions such as `typing.Protocol` do not provide concrete base classes for this check. Choose `any` when the function should accept any object with a particular behavior. Declared `.ui` interfaces retain their own signatures and allow opaque values produced by a factory.

### Python types while editing

The [U extension for VS Code](../../editors/vscode-u/README.md#static-analysis-with-pyright) uses Pyright to analyze installed Python libraries, local source and type stubs. Use **U: Select Python Interpreter** to choose the environment containing your packages. The editor can infer the result of a call and show the library's own signatures without importing the library. An explicit class annotation helps when the library reports `Any`. Editor feedback is separate from the rules of `ulang check`.

## Optional static interfaces

A `.ui` file is useful for a stable API. For example, [readings.ui](../../examples/python-local/readings.ui) expresses positional-only parameters with `/`, keyword-only parameters after `*` and optional values with `= ...`. Omitted arguments are supplied by Python. The interface does not import Python, generate a wrapper or install a dependency. Keep it consistent with the library version. A sibling U implementation, if present, is checked for agreement.

For variable argument lists, write `*values: int` to check each extra positional value and `**options: str` to check each extra keyword value. Named parameters after a positional variadic are keyword-only. A label matching a positional-only parameter may be captured by `**options`. The ordinary positional parameter is still required. Use `let name: any` for overloads that cannot be expressed with one signature.

```ui
module metrics
fn weighted(base: float, /, *samples: float, scale: float = ..., **weights: float) -> float
```

## Generating an interface

Use `ulang python-stub` when a stable Python API should be available to static checks and offline editor sessions. Ordinary dynamic imports work without generated files.

```sh
ulang python-stub statistics
ulang python-stub statistics -o statistics.ui
ulang check statistics.ui
```

To draft an interface without importing the module or its dependencies, run `--static` from the directory containing the local package or file. This works even when the package’s runtime dependencies are unavailable. For example, preview the bundled adapter from the repository root.

```sh
(cd examples/python-local && ulang python-stub --static readings)
```

For `pkg.ops`, static inspection searches `pkg-stubs/ops` first, then `pkg/ops`. At each location it looks for `__init__.pyi` inside a package, then a sibling `.pyi` file. A stub takes precedence over the implementation. The parser can fill missing declarations from `pkg/ops/__init__.py` or `pkg/ops.py`. It also accepts local `.py` files directly, including packages with `py.typed` and individual files without a marker. A missing or invalid primary file fails the command. There is no fallback to a live import or a search of installed packages.

For a live inspection of an installed module, omit `--static`. To write a nested interface, create its parent directory first.

```sh
mkdir -p collections
ulang python-stub collections.abc -o collections/abc.ui
```

* Both modes run a child interpreter. Choose a virtual environment with `--python-env DIR` or a specific external interpreter with `--interpreter PATH`. These options are mutually exclusive. They affect this inspection process only. The timeout defaults to 30 seconds and can be set with `--timeout 1` through `--timeout 120`.
* Always select a trusted interpreter. By default, inspection searches the current directory and selected environment and imports Python code with your permissions. Use it only for trusted modules. With `--static`, Python runs with `-I -S -B` and reads syntax without evaluating annotations, decorators or defaults. It cannot discover dynamically created names. Neither `check` nor `fmt` starts Python.
* Standard output contains only the generated text. With `-o`, the parent directory must exist and the path must end in the module's components with the `.ui` extension. The command validates the result before creating a new file and refuses to replace an existing file.
* Review signatures before using or committing them. The generator preserves known argument conventions, classes, fields and supported annotations. It falls back to `any` or a variadic callable when metadata is insufficient. For static overloads, a single declaration preserves shared parameter names and positions, widens conflicting types to `any` and uses a variadic callable for incompatible shapes. Names that cannot be written as U identifiers are omitted. Use `python.get` or `python.invoke` for those names. Runtime extensions, overloaded calls and generated attributes may require manual edits. Recheck the interface when changing dependency versions.

### Typed batch transforms

Both inspection modes can preserve ordinary Python type variables on classes, methods and functions. This lets the checker infer the input to a U callback from the rows passed alongside it. Save this example as `batches.py`.

```python
from typing import Callable

def transform[T, R](rows: list[T], f: Callable[[T], R]) -> list[R]:
    return [f(row) for row in rows]

def sample() -> tuple[str, int]:
    return "cat", 7
```

Run `ulang python-stub --static batches -o batches.ui` from the same directory. The generated interface keeps the callback's input and result types separate.

```ui
module batches

fn transform<T, R>(rows: Array<T>, f: fn(T) -> R) -> Array<R>
fn sample() -> (str, int)
```

Run the caller from the directory containing both `batches.py` and `batches.ui`. The checker knows that `row[0]` is a string and `row[1]` is an integer.

```sh
ulang run - <<'U'
use batches

let rows = [batches.sample()]
let names: Array<str> = batches.transform(rows, |row| row[0])
assert(names[0] == "cat")
U
```

The generator also recognizes `Generic[T]` with `TypeVar`, nested lists and dictionaries with supported keys, fixed-length tuples and fixed-arity `Callable` signatures. A one-element `tuple[int]` becomes `(int,)`. For `Annotated[T, ...]` it keeps the underlying type and omits the Python metadata.

Review any `any` entries. Optional and union types, variadic tuples and callbacks with an unspecified parameter list remain dynamic. The same applies to `tuple[()]` because U's `()` crosses the Python boundary as `None`. Known type variable bounds, constraints, defaults and parameter packs can prevent a generic declaration from being expressed in U.

### Unpacking Python results in the editor

Some native functions describe multiple outputs in a docstring. An unambiguous signature such as `summary(rows) -> (Row, Score)` lets the editor suggest members for both values in `let (row, score) = summary(rows)`. A docstring alone leaves the generated `.ui` result as `any`.

A declared tuple subclass can provide both named members and fixed positions. For example, `class Pair(tuple[Row, Score])` keeps the name `Pair` in a generated interface. During live inspection the editor can also use an adjacent `.pyi` for a tuple subclass already loaded by the same package. It does not import another module to find the declaration. Variable-length results and classes with custom iteration or indexing supply no fixed positions.

### Named tuples and typed dictionaries

A Python `NamedTuple` supports both field access and unpacking. A `TypedDict` creates an ordinary dictionary. Save this example as `records.py`.

```python records.py
from typing import NamedTuple, NotRequired, TypedDict

class Prediction[T](NamedTuple):
    label: T
    score: float = 1.0

class Config(TypedDict):
    steps: int
    tag: NotRequired[str]
```

Run `ulang python-stub --static records -o records.ui` in the same directory. Save the following as `main.u` and run `ulang run main.u`.

```u
use records

let pred = records.Prediction("cat")
let label: str = pred.label
let (name, score) = pred
let cfg = records.Config(steps: 4)
assert(name == label)
assert(score == 1.0)
assert(cfg["steps"] == 4)
assert(cfg.get("tag", "") == "")
```

The generated `Prediction<T>` has read-only fields and an optional `score` parameter. For named tuples with up to 32 fields, the editor can infer the positions for unpacking. A custom iterator, indexer or length method disables this inference.

The generated `Config` factory returns `Dict<str, any>`. The editor can infer the type of a literal key lookup on dictionaries with up to 256 declared keys. The generated interface leaves key-specific types and required keys unchecked. Use `get` with a default for optional keys such as `tag`. Even when a dictionary has a key named `"get"`, `cfg.get` still refers to the method.

Both inspection modes recognize ordinary class declarations and literal field lists or dictionaries passed to `typing.NamedTuple` and `typing.TypedDict`, including import aliases. Computed layouts may need live inspection of a trusted module.

### Dataclass constructors and fields

For a standard Python dataclass, the generator can derive the constructor from the field declarations. Save the following as `samples.py`.

```python
from dataclasses import dataclass, field

@dataclass(frozen=True, slots=True)
class Sample:
    label: str
    values: list[float] = field(default_factory=list)
    weight: float = field(default=1.0, kw_only=True)
```

Run `ulang python-stub --static samples -o samples.ui`. Static inspection leaves the factory unevaluated and marks its argument as optional. The `*` keeps `weight` keyword-only. Frozen fields become `const` declarations.

```ui
module samples

class Sample {
    fn init(label: str, values: Array<float> = ..., *, weight: float = ...) -> ()
    const label: str
    const values: Array<float>
    const weight: float
}
```

In U, `samples.Sample("cat", weight: 2.5)` uses a fresh list from the Python factory. The checker rejects assignments to `sample.weight` on the resulting instance.

Static inspection recognizes direct imports and import aliases of `dataclasses.dataclass` and `dataclasses.field`. It follows a single chain of dataclass bases in the same file. An explicit `__init__` takes precedence. Fields with `init=False` and `ClassVar` annotations stay out of the constructor. `InitVar` parameters appear only in the constructor. The `KW_ONLY` marker affects subsequent fields.

Additional decorators, unresolved bases or computed options can leave the constructor dynamic. Live inspection of a trusted module can recover its actual call signature. Review the resulting interface when a library changes how instances are built.

The bundled [python.ui](python.ui) and [bridge.py](bridge.py) provide the helper API. The [native binding guide](../../docs/native.md) describes the separate C boundary.
