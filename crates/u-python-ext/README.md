# U for Python

Call public U functions, classes and iterators from an existing CPython 3.13 or 3.14 process. Python and U can exchange objects directly, including arrays and tensors owned by scientific libraries.

```python
import inspect
import ulang

source = """
pub let total = 0
pub fn add(value: int, scale: int = 2) -> int {
    total += value * scale
    total
}
"""

with ulang.compile(source, filename="counter.u") as counter:
    print(inspect.signature(counter.add))
    assert counter.add(3) == 6
    assert counter.add(value=2, scale=4) == 14
    assert counter.total == 14
```

## Load a checked module

- `ulang.load(path)` reads a UTF-8 `.u` file. Paths can be strings or path-like objects.
- `ulang.compile(source, *, filename="main.u")` takes a Python string. The filename anchors relative U imports and diagnostics. The source stays in memory.
- Each call checks the U source and its U dependencies before evaluating top-level code. Each successful load has independent U bindings and uses checked snapshots of the imported U sources.
- Use `module.exports()` to list public names in declaration order. Attributes read the current binding. Use `module["close"]` or `module["exports"]` for names that collide with Python methods.

**Load only trusted programs.** Initialization runs U code, including its Python imports. The extension uses the host interpreter's normal Python import path and module cache. It leaves the Python environment, `sys.path` and `sys.argv` under the caller's control. Native `extern c` declarations are rejected before evaluation.

## Import a U file by name

Map a top-level Python name to a trusted file for the duration of a block. For a file `model.u` containing `pub fn double(x: int) -> int: 2*x`, use the following pattern.

```python
import ulang

with ulang.imports({"local_model": "model.u"}):
    import local_model
    from local_model import double

assert double(21) == 42
local_model.__ulang__.close()
```

Importing `ulang` alone registers no finder. The block accepts exact Python identifiers, rejects keywords and names already in `sys.modules` or another mapping, and gives ordinary Python importers priority. Choose a unique name. Relative paths use the working directory at block entry. The first import reads the file and resolves its U dependencies relative to that source. The mapping adds no directories to `sys.path`.

Use the loading thread for imports, reloads and calls. Python's import cache is process-wide. Leaving the block removes the finder and its own cache entries. Keep the imported module or its `__ulang__` owner alive for any retained functions. Attributes read current public bindings. A `from` import takes the current value. Python reserves double-underscore names on the proxy. Use `local_model.__ulang__["__name__"]` for a U export with that spelling.

Inside the block, `importlib.reload(local_model)` keeps the same Python module and swaps its U owner only after successful initialization. To keep using old handles, save `previous = local_model.__ulang__` before reloading and close `previous` when finished.

## Type-check a Python import

Name the stub after the Python import. For the example above, run the following command next to the Python client with the U CLI on `PATH`.

```sh
ulang export-pyi model.u -o local_model.pyi
```

A Python 3.13 or 3.14 type checker can now check `local_model.double(21)` and flag `local_model.double("21")`. At runtime you still need the installed U package, the source file and the `ulang.imports` block. The `.pyi` file contains no implementation.

Omit `-o` to preview a stub. Regenerate it when the public API changes. The command checks the U import graph without running initializers, calling Python or loading native libraries. It rejects errors and `extern c` declarations before writing. Use a fresh output path each time and review changes before replacing a previous stub.

The stub describes public functions, variables, classes, interfaces, enums and variant constructors. It retains positional and keyword restrictions, generic parameters that can be inferred from arguments, and defaults as `...`. Type hints for imported Python classes refer to the original module, so install its type information in the client's environment. A decorator, private type or dynamic value can force a fallback to `Any`. A parameter name that Python cannot bind makes the parameter list dynamic. Access reserved export names through `__ulang__`.

U interfaces appear as Python protocols for checking method shapes. A matching shape alone does not grant U declaration identity at runtime. The loading thread, module lifetime and conversions still matter.

For a parameter declared as `Iterable<T>`, pass a U instance that implements `Iterable<T>`. Its generated protocol exposes both the U method `items.iter()` and Python's `iter(items)`. A Python list, range or iterator lacks the U implementation. If the parameter is `Iterator<T>`, a Python iterator such as `iter([1, 2])` works directly.

## Inspect functions, classes and enums

`inspect.signature(callback)` exposes parameter names, binding modes and annotations. Defaults appear as `Ellipsis` because U evaluates them at call time. `inspect.get_annotations(callback)` reports Python primitives and keeps U-specific types as strings. Untyped `any` arguments carry no Python annotation. When a U parameter name cannot be expressed in a Python signature, inspection falls back to `*args, **kwargs`. Pass the original spelling through a keyword dictionary.

Use `dir(instance)` for fields and inherited methods. `isinstance(instance, model.Model)` accepts actual U subclasses and also works with public U interface and enum declarations. Separate declarations with the same name remain distinct. A public enum provides constructors such as `model.State.Busy(3)` and unit values such as `model.State.Ready`.

## Index a U dataset from Python

A U class with `__len__` and `__getitem__` can feed a PyTorch data loader directly. Keep the module open and use `num_workers=0` for a live instance. The [worker example](#run-in-data-workers) shows how to run U code in separate processes.

```python
import numpy as np
import torch
from torch.utils.data import DataLoader, Subset
import ulang

source = """
pub class Rows {
    let values = [2, 3, 5]
    fn __len__() -> int: len(self.values)
    fn __getitem__(i: int) -> int: self.values[i]
    fn __setitem__(i: int, value: int) { self.values[i] = value }
}
"""
with ulang.compile(source) as data:
    rows = data.Rows()
    rows[np.int64(2)] = 7
    selected = Subset(rows, torch.tensor([2, 0]))
    loader = DataLoader(selected, batch_size=2, num_workers=0)
    assert next(iter(loader)).tolist() == [7, 2]
```

For an `int` key, Python reads, writes and deletions use the lossless `__index__` protocol. NumPy integer scalars, integer tensor scalars and Python booleans work (`False` selects position 0 and `True` selects position 1). A float or slice raises `TypeError`. An index outside the signed 64-bit range raises `OverflowError`. Exceptions raised by `__index__` propagate to the caller. Ordinary function arguments and the value assigned by `__setitem__` keep their usual type checks.

Declare the key as `any` to handle slices or custom Python keys directly. With a length and a key that accepts integers, Python can iterate through positions from zero to length minus one. A string-keyed mapping can provide its own `__iter__` method or implement `Iterable<T>` to choose what to yield.

The generated stub uses `typing.SupportsIndex` for integer keys. Both `rows[i]` and `rows.__getitem__(key=i)` take the same key. For an explicit write use `rows.__setitem__(key=i, replacement=value)`. The bridge supplies these keyword names even when U uses different names. Use subscript syntax with an interface annotation, since some type checkers treat its special methods as positional only.

For an enum, the stub describes indexing a tag such as `state[i]`. Calling the method on the enum declaration itself passes the tag explicitly and follows the original U function signature and integer checks.

For a deletion, declare `fn __delitem__(key: int)` and use `del rows[i]`. Python discards the result of a deletion statement. A direct call to `rows.__delitem__(...)` retains the U method's result, defaults and keyword labels.

### Specialize a generic key

A key declared with a class type parameter such as `K` initially accepts Python objects without calling `__index__`. Once U checks the instance against a concrete type such as `Rows<int>`, subsequent reads and writes use that type. A string key removes implicit integer iteration, including from previously obtained iterators. Explicit iterators continue to work. All Python aliases keep the same object.

When a generic sequence becomes a mapping, the bridge changes the instance's Python class to update protocol checks. If a Python audit hook blocks the change, its exception propagates after U has committed the key type. The previous Python class can still report `Iterable`, but attempts to iterate by position raise `TypeError`.

## Use U objects with Python operators

Declare the method that Python should call on a U instance or enum value. For example, a column can supply an integer index and choose how to display it.

```python
import operator
import ulang

with ulang.compile("""
pub class Column {
    let position = 0
    fn init(position: int) { self.position = position }
    fn __index__() -> int: self.position
    fn __str__() -> str: f"column {self.position}"
}
""") as data:
    column = data.Column(1)
    assert operator.index(column) == 1
    assert ["label", "tokens"][column] == "tokens"
    assert str(column) == "column 1"
```

For matrix operations, implement `__matmul__` for `layer @ x` or `__rmatmul__` for `x @ layer`. This example uses the original tensors. The output and its gradient graph survive the U module closing.

```python
import torch
import ulang

with ulang.compile("""
use torch
pub class Projection {
    let weight: any = ()
    fn init(w: torch.Tensor) { self.weight = w }
    fn __rmatmul__(x: torch.Tensor) -> torch.Tensor: x @ self.weight
}
""") as layers:
    w = torch.tensor([[2.0], [3.0]], requires_grad=True)
    x = torch.tensor([[4.0, 5.0]], requires_grad=True)
    y = x @ layers.Projection(w)

y.sum().backward()
assert y.item() == 23.0
assert x.grad.tolist() == [[2.0, 3.0]]
assert w.grad.tolist() == [[4.0], [5.0]]
```

The [forwarded methods](../../stdlib/python/slots.txt) cover conversions, formatting, numeric operations, comparisons, membership, reversal, deletion and context managers. These complement the existing length, indexing, truth, iteration and call protocols. Python chooses the operation and checks its result. U checks the declared parameter and result types.

- Define methods, including any `impl` blocks, before passing the instance to Python. Its live wrapper keeps the protocols present when it was created. Later ordinary member lookups can still see new methods. A callable field does not add a protocol.
- A U operator implementation such as `impl Add` controls U expressions. Use `__add__` or `__radd__` for Python. To let the other operand handle an unsupported case, import `builtins` and return `builtins.NotImplemented` from a method returning `any`.
- Overriding `__eq__` without defining `__hash__` makes instances unhashable. A hash must stay consistent with equality while an object serves as a dictionary key.
- Python `with` calls both `__enter__` and `__exit__`. The latter receives the original exception type, value and traceback on failure. Return `false` to propagate the failure.
- Lifetime, attribute interception and descriptor hooks such as `__del__` and `__getattribute__` stay under the bridge's control. Only the supported operations participate in Python's special method lookup.

## Pass a U function to a tracer

Many Python APIs work directly with a U callback. If a tool requires a Python function with formal slots in its code object, wrap the callback with `ulang.as_function`. For example, capture two named inputs with PyTorch FX.

```python
import inspect
import torch
import ulang

with ulang.compile("pub fn dot(a: any, b: any) -> any: (a * b).sum()") as ops:
    dot = ulang.as_function(ops.dot)
    assert inspect.isfunction(dot)
    graph = torch.fx.symbolic_trace(dot)

a = torch.tensor([2.0, 3.0], requires_grad=True)
b = torch.tensor([4.0, 5.0])
loss = graph(a=a, b=b)
assert loss.item() == 23.0
loss.backward()
torch.testing.assert_close(a.grad, b)
```

This graph contains only Python tensor operations, so it remains usable after the U module closes. Give a traced graph explicit inputs. FX sees `Ellipsis` for a U default expression and cannot evaluate that expression after capture. Calling the untraced adapter still needs the open owner on the same thread. The [bridge reference](../../stdlib/python/README.md#supply-a-python-function-to-an-inspection-tool) covers argument binding and defaults.

### Trace a function with defaults

FX supplies a symbolic proxy for each parameter it traces. A proxy cannot satisfy a U `float` annotation or make a data-dependent decision. Put just the dynamic tensor inputs in a Python wrapper and let the U call bind its other arguments during tracing.

```python
import torch
import ulang

source = """
pub fn scale(x: any, rate: float = 2.0, *, bias: float = 1.0) -> any {
    x * rate + bias
}
"""
with ulang.compile(source) as ops:
    default = torch.fx.symbolic_trace(lambda x: ops.scale(x))
    tuned = torch.fx.symbolic_trace(lambda x: ops.scale(x, rate=3.0, bias=0.5))

x = torch.tensor([1.0, 2.0], requires_grad=True)
torch.testing.assert_close(default(x), torch.tensor([3.0, 5.0]))
grad, = torch.autograd.grad(tuned(x).sum(), x)
torch.testing.assert_close(grad, torch.tensor([3.0, 3.0]))
```

The first trace evaluates the U defaults once. The second captures explicit values. Both graphs accept just `x`. Trace again to change the fixed values. For a rate that should vary at runtime, make it a required `any` input and pass it to the graph on every call.

### Select the inputs in the adapter

The same two traces can use `ulang.as_function` directly. The adapter gives FX a Python function with one required argument, `x`. Its code object and inspected signature agree.

```python
import inspect
import torch
import ulang

source = "pub fn scale(x:any, rate:float=2.0, *, bias:float=1.0) -> any: x * rate + bias"
with ulang.compile(source) as ops:
    default = ulang.as_function(ops.scale, inputs=("x",))
    tuned = ulang.as_function(ops.scale, inputs=["x"], bind={"rate": 3.0, "bias": 0.5})
    assert str(inspect.signature(tuned)) == "(x)"
    standard_graph = torch.fx.symbolic_trace(default)
    tuned_graph = torch.fx.symbolic_trace(tuned)

x = torch.tensor([1.0, 2.0], requires_grad=True)
torch.testing.assert_close(standard_graph(x), torch.tensor([3.0, 5.0]))
grad, = torch.autograd.grad(tuned_graph(x).sum(), x)
torch.testing.assert_close(grad, torch.tensor([3.0, 3.0]))
```

Pass a list or tuple of unique names in declaration order. Selected inputs are required even if U defines defaults for them. They retain their annotations and positional-only or keyword-only restrictions. An empty list makes a zero-argument function. Every other required parameter needs a value in `bind`. The adapter copies the mapping and retains its values by reference. Normal U argument conversion and type checks happen at call time.

The original form `ulang.as_function(callback)` keeps the full signature, including variadic arguments. Selection needs fixed parameters. Use `bind` only with `inputs`, and never bind a selected input. When supplying a positional-only argument, include all earlier positional-only arguments. The [same options work in U](../../stdlib/python/README.md#supply-a-python-function-to-an-inspection-tool).

## Update a Python container

An ordinary Python list or dictionary can become a U value copy. A U function that mutates the copy leaves the original container unchanged. Use `python.callback_raw` for a function that must write through to Python-owned storage, such as a training hook that updates a PyTorch optimizer group. Accept the retained handle as `any`.

```python
import torch
import ulang

source = """
use python
fn halve(group: any) { group["lr"] *= 0.5 }
pub let update = python.callback_raw(halve)
"""
weight = torch.nn.Parameter(torch.tensor([2.0]))
optimizer = torch.optim.SGD([weight], lr=0.5)
with ulang.compile(source) as ops:
    ops.update(optimizer.param_groups[0])

assert optimizer.param_groups[0]["lr"] == 0.25
weight.square().sum().backward()
optimizer.step()
torch.testing.assert_close(weight, torch.tensor([1.0]))
```

Alternatively, accept the optimizer object and [write through its member](../../stdlib/python/README.md#write-through-a-python-container) in U. Keep the module open on its loading thread for every callback.

## Work in IPython or Jupyter

Install the wheel in your Python kernel's environment with IPython 9 or newer. The `ipython` extra provides this optional dependency. A plain `import ulang` works without IPython and registers no magics.

Load the extension once in a Python cell.

```ipython
%load_ext ulang
```

Start a new cell with `%%u` and one Python variable name. The header takes a literal identifier. Expressions, variable interpolation and reserved shell names are rejected.

```ipython
%%u model
pub fn double(x: any) -> any: x * 2
pub fn energy(x: any) -> any: (x * x).sum()
```

Call the public functions in later Python cells. Pass notebook values as arguments. For example, with PyTorch installed, the original tensor participates in autograd.

```python
import torch

assert model.double(21) == 42
samples = torch.tensor([2.0, 3.0], requires_grad=True)
loss = model.energy(samples)
loss.backward()
assert samples.grad.tolist() == [4.0, 6.0]
```

The cell stays in memory. U imports resolve relative to the kernel's working directory. Diagnostics use a synthetic filename such as `ipython-3-model.u` and count the magic header as line one.

Rerunning `%%u model` replaces `model` only after successful checking and initialization. If you still use earlier callbacks, save `previous = model` before rerunning the cell. Keep that owner alive until you can call `previous.close()`. Use `%unload_ext ulang` to remove the magic. Existing module variables remain available. If another extension already provides `%%u`, you can call `ulang.compile` directly after `import ulang`.

## Keep the owner alive

Keep the returned `ulang.Module` open on the loading thread for as long as its functions, classes, instances or iterators are in use. A `with` block closes the module on exit. Alternatively call `module.close()` and check `module.closed`. Closing twice is safe. A suspended iterator can keep Python arguments alive. Avoid a strong reference from an argument back to the iterator that owns it. Such cycles span both runtimes and may survive Python garbage collection until you exhaust the iterator or close the module. Closing inside a callback immediately invalidates retained handles. A callback used after close or from another thread raises `ulang.RuntimeError`.

Plain Python booleans, signed 64-bit integers, floats, strings and `None` convert to corresponding U values. Ordinary lists, tuples and dictionaries can be copied across the boundary. Large integers, cyclic or shared container graphs and other Python objects retain Python identity through `any`. Explicit U container types request independent value copies of repeated rows. A cyclic graph cannot meet a native container contract. If a callback reports a nested type error, use the argument and indices in the message to locate the failing input. An explicitly typed U `float`, `int`, `bool` or `str` parameter can read the underlying value of a matching Python built-in subclass. Use `any` to preserve the subclass's Python behavior. Returning a Python object from U can therefore preserve an existing tensor's computation graph.

## Run in data workers

A live module or callback stays on its owning thread. To let multiple workers run the same trusted function, pass `ulang.WorkerFunction(path, export)` to a library that takes a callable. Each instance loads a fresh U module on its first call in each thread. For example, if `model.u` exports `double` as in the [import example](#import-a-u-file-by-name), a thread pool can call it directly.

```python
from concurrent.futures import ThreadPoolExecutor
import ulang

double = ulang.WorkerFunction("model.u", "double")
with ThreadPoolExecutor(max_workers=2) as workers:
    assert list(workers.map(double, [1, 4, 9])) == [2, 8, 18]
```

* `path` becomes absolute at construction. The first call checks and initializes the file, looks up the public export by name and forwards all arguments. Subsequent calls see the owner's current binding. A failed initialization can be retried. A failed call keeps its module and any effects that already occurred.
* `double.reset()` closes only the module on the calling thread. Its next call reloads the source. Resetting a worker during its call is an error. If the call returns a U iterator, later pulls run outside that call. Finish consuming it on the worker before resetting. A reset or worker shutdown invalidates any live U handles it returned. Prefer plain values or library objects independent of U.
* For process workers, use `spawn`. Put process startup inside `if __name__ == "__main__":` in a script. Pickling sends the absolute path and export name. Every unpickled copy starts cold, even if a parent already called the function. Each worker needs access to the same trusted files, wheel and dependencies. Never unpickle untrusted data. A worker inherited through `fork` refuses to dispatch.
* Keep one callable per persistent worker for repeated batches. A pool that unpickles a new callable per job will also reload the module per job. Thread-local owners isolate U globals. Python libraries still share normal process state, and the Python GIL can limit parallelism.

See the [PyTorch data loader](../../examples/python-host/README.md#spawn-data-workers) for a complete training example.

## Handle errors

`ulang.CompileError` is a `SyntaxError` with source information for parse, resolution and type failures. `ulang.RuntimeError` is a Python `RuntimeError` for U evaluation or lifetime failures. An exception raised by a Python function and propagated through U reaches Python with its original type and traceback. A callback returning a Python exception directly to its caller leaves traceback formatting to Python. This avoids repeatedly formatting all earlier frames when a callback raises the same exception object. The exception retains its traceback, cause and context. The extension does not roll back external effects already performed by a failing initializer.

U iterators signal normal exhaustion with `None` in the U `Option` protocol. Python sees that as `StopIteration`. A Python callback that unexpectedly raises `StopIteration` while a U iterator is producing a value would silently truncate a Python `for` loop. In that case, Python gets `ulang.RuntimeError` with the original exception in `__cause__`. Exhausting a delegated iterator is normal and the outer generator continues.

Look for a `U source` note below a Python traceback to find the U file and line where a library operation failed. The extension adds these notes when a Python exception reaches the host during initialization or a callback. It preserves existing notes, skips duplicate locations and leaves unusual exception metadata alone. A U handler that catches the failure or a context manager that suppresses it does not add a host note.
