# U core standard library

Every U program starts with the [prelude](prelude.u) and the core types below. The parser, checker, interpreter and editor use these bundled declarations. A runtime-backed `@lang` declaration gives the core contract. Run `ulang doc --std` to generate the full offline reference, or `ulang doc --std Array::getOption` to read one API in the terminal.

## Prelude

| Operation | Contract |
| --- | --- |
| `print(*values, sep: " ", end: "\n", flush: false)` | Writes positional values with optional named formatting controls. |
| `assert(condition)`, `assert(condition, message)` | Raises if the condition is false. |
| `len(value)` | Counts collection entries or Unicode scalars. |
| `int`, `float`, `bool`, `str`, `abs` | Convert a value or compute its absolute value. See [explicit conversions](#explicit-conversions). |
| `range(end)`, `range(start, end, step)` | Counts from zero or `start`, excluding `end`. The default step is one. |
| `iter(items)`, `iter(read, stop)` | Opens a cursor or repeatedly calls a supplier until a [sentinel](../../docs/collections.md#read-until-a-sentinel). |
| `next(cursor)`, `next(cursor, fallback)` | Returns an item. On exhaustion, raises or returns the supplied fallback. |
| `map(f, items, …)`, `filter(test, items)` | Lazily transforms aligned inputs or keeps matching items. `filter((), items)` tests each item directly. |
| `enumerate(items, start: 0)` | Pairs each item with a consecutive integer. |
| `batched(items, n)` | Yields arrays of up to `n` items. `strict: true` requires full batches. |
| `zip(*iterables)` | Builds tuples in input order. Both `zip` and multi-input `map` accept `strict: true` to detect unequal lengths. |
| `collect(items)` | Drains a finite iterable into a new array. |
| `sorted(items)` | Returns a stable ordering. Optional named arguments are `key` and `reverse`. |
| `reversed(sequence)` | Reads a snapshot of an array, tuple or string from back to front. |
| `sum(items, start: 0)` | Adds left to right. Empty input returns `start`. |
| `min`, `max` | Compare one iterable or multiple positional values. Both accept `key`. Only the iterable form accepts `default`. A tie keeps the first winner. |
| `anyOf`, `allOf` | Stop at the first true or false condition respectively. Empty inputs yield `false` and `true`. |

Use a **dot call** when the receiver is already available. Use `Type::method` when the receiver will arrive as a positional argument, for example in a callback.

```u
let labels = [" Alice ", "", " Bob "]
let names = labels.iter().map(str::toTrimmed).filter(()).collect()
assert(names == ["Alice", "Bob"])

let sizes = [names, ["Eve"]].iter().map(Array::len).collect()
assert(sizes == [2, 1])
assert(sizes.iter().sum() == 3)
```

A bound method operates on its receiver. A [receiver-first function](../../docs/naming.md#make-the-receiver-clear) uses its first parameter’s usual value or reference contract. An explicit receiver passed to an unbound class or core method also follows the call rules. Use `&` when the operation should edit caller storage.

```u
let ids = [1]
ids.push(2)
Array::push(&ids, 3)
assert(ids == [1, 2, 3])

let cursor = ids.iter()
assert(cursor.next() == Some(1))
assert(next(cursor) == 2)
assert(cursor.collect() == [3])
```

## Explicit conversions

The names `int`, `float`, `bool` and `str` are types in annotations and conversion functions in expressions. With no arguments they return `0`, `0.0`, `false` and `""`. Supply the input positionally.

```u
let widths = "128,64,32".split(",").map(int).collect()
assert(widths == [128, 64, 32])
assert(int("0b_1010", base: 0) == 10)
assert(int("ff", 16) == 255)
assert(int(-1.9) == -1 && float("2.5e-3") == 0.0025)
assert(!bool([]) && bool([0]) && str(false) == "false")

let errors = [-0.25, 0.5, -0.125]
let mean = errors.iter().map(abs).sum(start: 0.0) / float(errors.len())
assert(abs(mean - 7.0 / 24) < 1e-12)
```

- `int` truncates finite floats toward zero and checks signed 64-bit bounds. Text defaults to decimal. Bases 2 through 36 are explicit. Base 0 recognizes `0b`, `0o` and `0x` prefixes and rejects ambiguous text such as `"012"`.
- `float` supports decimal exponents, infinity and NaN. Large integers can lose precision. Both numeric conversions accept booleans and single underscores between digits.
- `bool` returns false for `()`, `false`, zero and empty native collections or strings. Testing a native iterator returns true without advancing it, even after exhaustion.
- `str` uses U display rules. Use [formatted strings](../../docs/formatting.md) for decimal places, width and padding.
- `abs` preserves native numeric type. Boolean inputs and the minimum signed 64-bit integer raise. Foreign values can supply their own operation, including PyTorch’s differentiable absolute value.

[Python handles](../python/README.md#explicit-conversions) use the host conversion protocols. Use `builtins.int` when a library needs the Python class or arbitrary-precision integers.

## Printing values

`print()` writes a blank line. A tuple stays one value unless expanded with `...`. Use `flush: true` for an immediate progress update without a newline.

```u
print("epoch", 3, sep: "=", end: "  ", flush: true)
print("loss", 0.25, sep: "=")
print((1, 2))
let options = {"sep": "/"}
print(...range(3), ...:options)
```

```text
epoch=3  loss=0.25
(1, 2)
0/1/2
```

`let emit = print` keeps all call forms. A binding annotated `fn(int, str) -> ()` restricts calls to those two positional arguments.

## Optional values and results

| Type | Test | Transform or recover | Extract with fallback |
| --- | --- | --- | --- |
| [Option](option.u) with `Some(value)` or `None` | `isSome`, `isNone` | `map`, `andThen`, `orElse` | `unwrapOr`, `unwrapOrElse` |
| [Result](result.u) with `Ok(value)` or `Err(error)` | `isOk`, `isErr` | `map`, `mapErr`, `andThen`, `orElse` | `unwrapOr`, `unwrapOrElse` |

`map` transforms a present or successful value. `mapErr` transforms an error. `andThen` chains an operation returning the same family of containers. `orElse` supplies a replacement container on absence or error. `unwrapOr` takes an eager value. `unwrapOrElse` calls its fallback only when needed.

The prelude also provides `isSome(value)`, `isNone(value)`, `optionOr(value, fallback)`, `isOk(result)`, `isErr(result)` and `resultOr(result, fallback)`.

```u
let prices = {"pen": 3, "pad": 8}
let price = prices.getOption("pad")
assert(price.map(|cost| cost * 2).unwrapOr(0) == 16)
assert(Option::unwrapOr(prices.getOption("missing"), 0) == 0)
```

## Collections and absence

[Array](array.u) accepts `[T]` or `Array<T>`. [Dict](dict.u) uses `Dict<K, V>`. Keys are `int`, `bool` or `str`. Dictionary iteration yields `(key, value)` in insertion order.

| Intent | Array | Dict |
| --- | --- | --- |
| Inspect | `len`, `isEmpty`, `contains`, `indexOf`, `findIndex` | `len`, `isEmpty`, `containsKey` |
| Look up | `getOption`, `a[index]` | `getOption`, `getOr`, `get`, `d[key]` |
| Add or replace | `push`, `extend`, `insert` | `insert`, `getOrInsert`, `update` |
| Remove | `popOption`, `removeAt`, `removeAtOption`, `clear` | `removeOption`, `clear` |
| Reorder or test order | `reverse`, `sort`, `isSorted` | Insertion order |
| View existing slots | `asReversed`, `asSorted` | `asValues`, `asItems` |
| Make a shallow copy | `shallowCopy`, `toReversed`, `toSorted` | `shallowCopy`, `toKeys`, `toValues`, `toItems` |
| Copy nested U data | `deepCopy` | `deepCopy` |
| Take an iteration snapshot | `iter` | `iter`, `values`, `items` |

A view reads and writes captured slots. A shallow copy owns its outer slots. See [what stays shared](../../docs/naming.md#know-what-stays-shared). A literal `[job]` keeps the original class instance. `queue.push(job)` inserts a copy of an ordinary instance. Membership compares the stored objects. See [storing instances](../../docs/collections.md#store-class-instances).

Negative array indices count from the end. `insert(-1, x)` inserts before the last item. Inserting at the array length appends. `indexOf` and `removeAt` require success. Use `findIndex` and `removeAtOption` for optional results.

`pop()`, `d.get(key)` and `d.remove(key)` use `()` for absence. Prefer the corresponding `Option` methods when unit is a valid value. `get(key, fallback)` accepts a fallback of another type. `getOr` and `getOrInsert` require the dictionary’s value type. See [fallback behavior](../../docs/collections.md#look-up-a-key-with-a-fallback).

The compatibility alias `append` forwards to `push`. Earlier spellings remain searchable in the [API reference](../../docs/documentation.md).

## Primitives and strings

[Primitive declarations](primitives.u) supply these methods.

| Receiver | Methods |
| --- | --- |
| `int` and `float` | `add`, `sub`, `mul`, `div`, `floorDiv`, `rem`, `pow`, `neg`, `eq`, `lt`, `le`, `gt`, `ge` |
| `int` | `shl`, `shr`, `invert` |
| `int` and `bool` | `bitAnd`, `bitOr`, `bitXor` |
| `bool` | `and`, `or`, `not`, `eq` |
| `any` | `eq` |
| `str` | `add`, `eq`, `lt`, `le`, `gt`, `ge`, `len`, `isEmpty`, `iter`, `split`, `splitLines`, `toTrimmed`, `toLowercase`, `toUppercase`, `startsWith`, `endsWith`, `contains`, `toReplaced`, `join` |

[Strings](str.u) index and compare Unicode scalars. A proper prefix comes first. Case conversion can change length. See [text and collection examples](../../docs/collections.md).

## Interfaces

The [operator interfaces](interfaces.u) are `Add`, `Sub`, `Mul`, `Div`, `FloorDiv`, `Rem`, `Pow`, `MatMul`, `BitAnd`, `BitOr`, `BitXor`, `Shl`, `Shr`, `Invert`, `Ord`, `Neg`, `Not`, `And`, `Or` and `Eq`. `MatMul` supplies `matMul`. `Ord` supplies the four ordered comparisons.

`Iterable<T>` opens a cursor with `iter()`. `Iterator<T>` advances it with `next() -> Option<T>`. See the [runtime guide](../../docs/runtime.md) for value passing, iteration and references.
