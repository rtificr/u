# U core standard library

Every U script receives the following names without an import. The parser,
checker, runtime and editor share the bundled source inventory. The runtime
creates fresh bindings for each interpreter. A linked `@lang` declaration
must match the registered owner, name, parameters and result.

Run `ulang doc --std --open` to browse the reference or `ulang doc batched`
to read a single declaration in the terminal. See the [naming conventions](../../docs/naming.md)
for copy and mutation rules.

## Prelude

| Call | Behavior |
| --- | --- |
| `print()`, `print(x, y, sep: " ", end: "\n", flush: false)` | Writes zero or more values to stdout and returns `()`. See [printing values](#printing-values). |
| `int(value)`, `int(text, base: 16)`, `float(value)` | Convert a number, boolean, string or compatible host value. See [conversions](#explicit-conversions). |
| `bool(value)`, `str(value)` | Request a truth test or display string. |
| `abs(value)` | Absolute value of an integer, float or compatible host object. |
| `len(value)` | Counts array elements, dictionary entries, tuple elements, string scalars or a foreign object's reported length |
| `assert(condition)` and `assert(condition, message)` | Returns `()` when true and raises a diagnostic when false. The optional message is a string |
| `range(end)`, `range(start, end)`, `range(start, end, step)` | Yields integers up to an exclusive end. Start defaults to zero and step to one. A negative step counts down. Zero is invalid. |
| `iter(items)` | Returns a cursor over an iterable. Native collections take a snapshot. An existing iterator keeps its position. |
| `iter(read, stop)` | Calls `read()` on demand until a result equals `stop`. The [sentinel](../../docs/collections.md#read-until-a-sentinel) ends the stream without being yielded. |
| `next(cursor)`, `next(cursor, fallback)` | Returns one item. On exhaustion it returns the supplied fallback or raises a native error. The fallback is evaluated before the pull. For an `Option`, call `cursor.next()`. |
| `map(f, items)`, `map(f, a, b, strict: true)` | Lazily calls `f` with one argument from each of one or more inputs. Stops at the shortest by default. The keyword-only boolean `strict` checks for unequal lengths. |
| `filter(keep, items)`, `filter((), items)` | Yields items for which `bool(keep(item))` is true. A unit predicate tests `bool(item)` directly. See [stream examples](../../docs/collections.md#transform-and-filter-a-stream). |
| `enumerate(items)`, `enumerate(items, start: n)` | Lazily pairs each item with its index, starting at zero by default. |
| `batched(items, n)`, `batched(items, n, strict: true)` | Yields fresh arrays of up to `n` elements. A short final batch is valid unless `strict` is true. See [batching examples](../../docs/collections.md#batching-a-stream). |
| `zip()`, `zip(items)`, `zip(a, b, c, strict: true)` | Lazily yields one tuple per row from any number of input iterables. Stops at the shortest by default. The optional boolean keyword `strict` checks for unequal lengths as rows are requested. See [zip examples](../../docs/collections.md#combining-iterables-with-zip). |
| `collect(items)` | Returns an array of the remaining items in iteration order. |
| `sorted(items)`, `sorted(items, key: f, reverse: true)` | Returns a stable ordered array. Both named arguments are optional. See [ordering examples](../../docs/collections.md#ordering-and-reversing). |
| `reversed(items)` | Returns a backward cursor over a snapshot of a native array, tuple or string. |
| `sum(items)`, `sum(items, start: value)` | Adds numeric items to the starting value, which defaults to integer zero. |
| `min(items)`, `max(items)`, `min(a, b, …)`, `max(a, b, …)` | Keeps the first tied winner. Both forms accept a named `key`. Use `default` with one iterable to handle empty input. See [examples](../../docs/collections.md#choosing-the-minimum-or-maximum). |
| `any_of(items)`, `all_of(items)` | Stops at the first true or false condition respectively. Empty inputs return false and true respectively. |

`any` remains the dynamic type. See [Consuming iterators](../../docs/collections.md#consuming-iterators)
for examples and empty-input behavior.

The linked names are declared in [prelude.u](prelude.u). The
[operator and iteration interfaces](interfaces.u) include `Add`, `Sub`,
`Mul`, `Div`, `FloorDiv`, `Rem`, `Pow`, `MatMul`, `BitAnd`, `BitOr`, `BitXor`,
`Shl`, `Shr`, `Invert`, `Ord`, `Neg`, `Not`, `And`, `Or`,
`Eq`, `Iterator` and `Iterable`. Ordinary U classes can supply explicit
implementations of these interfaces.

```u
let widths = [2, 3, 4]
let rows = [size * size for size in widths]
let named = {f"row_{i}": n for i, n in enumerate(rows)}
assert("row_1" in named)
assert(named.get_option("row_0") == Some(4))
assert(named.get_option("missing") == None)
let remaining = iter(rows)
assert(9 in remaining)
assert(collect(remaining) == [16])
assert(sum(rows) == 29)
```

## Explicit conversions

The type names `int`, `float`, `bool` and `str` also name functions in the prelude. Calling one with no arguments produces `0`, `0.0`, `false` or `""`. Pass a value positionally. To supply an integer base, use a second positional value or the label `base`.

```u
let widths = [int(part) for part in "128,64,32".split(",")]
let flags = int("0b_1010", base: 0)
assert(widths == [128, 64, 32] && flags == 10)
assert(int("ff", 16) == 255)
assert(int(-1.9) == -1 && float("2.5e-3") == 0.0025)
assert(!bool([]) && bool([0]) && str(false) == "false")
assert(sum(int(x) for x in ["10", "8", "2"]) == 20)
let errors = [-0.25, 0.5, -0.125]
let mean = sum(abs(e) for e in errors) / float(len(errors))
assert(abs(mean - 7.0 / 24) < 1e-12)
```

- `int` truncates finite floats toward zero. It rejects results outside the signed 64-bit range. The default text base is decimal. Explicit bases range from 2 to 36. Base 0 recognizes `0b`, `0o` and `0x` prefixes and rejects ambiguous unprefixed values such as `"012"`. A matching prefix may be followed by one underscore.
- `float` reads decimal text, including exponents and special values such as `"inf"` and `"nan"`. Converting a large integer to a float can lose precision. Both numeric functions convert `true` to one and `false` to zero. Native numeric text accepts ASCII digits, optional signs, surrounding Unicode whitespace and single underscores between digits.
- `bool` is false for `()`, false, numeric zero and empty native strings, arrays, tuples and dictionaries. A native iterator is true even after exhaustion. A truth test never pulls from that iterator. Explicit conversion leaves the rules for `if` and `while` unchanged.
- `str` uses U's display conventions for native values. Use a [formatted string](../../docs/formatting.md) for padding, precision and fixed decimal places.
- `abs` preserves the native numeric type. It rejects a boolean and reports overflow for `-9223372036854775808`. A foreign object can define its own result. For example, `abs(tensor)` participates in autograd.

[Python objects](../python/README.md#explicit-conversions) use the host's conversion methods. Qualifying a Python type or callable as `builtins.int` remains useful for arbitrary-precision integers or when a library requires the Python class itself.

## Printing values

`print()` writes a blank line. Values are positional and a tuple stays
one value unless you expand it with `...`. The optional named arguments
`sep` and `end` take strings. They default to a space and a newline.
Use `flush: true` to send a progress update immediately, even without a
trailing newline.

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

A function alias such as `let emit = print` keeps the full call signature.
A positional annotation such as `let emit: fn(int, str) -> () = print`
restricts calls through that binding to the declared parameters.

## Optional values and results

[Option](option.u) distinguishes `Some(value)` from `None`. Test with
`is_some` and `is_none`. Use `map` to transform the payload, `and_then` to
chain an operation returning another option and `or_else` for a lazy
replacement option. Use `unwrap_or` for an eager fallback value and
`unwrap_or_else` to compute one only if needed. Free helpers include
`is_some(option)`, `is_none(option)` and `option_or(option, fallback)`.

[Result](result.u) distinguishes `Ok(value)` from `Err(error)`. Test with
`is_ok` and `is_err`. Transform the success with `map` or the error with
`map_err`. Chain results with `and_then` and handle errors with `or_else`.
Use `unwrap_or` or `unwrap_or_else` for a fallback value. Free helpers
include `is_ok(result)`, `is_err(result)` and `result_or(result, fallback)`.
Methods also accept the receiver first, as in `Result.map(r, transform)`.

Existing code may use `isSome`, `isNone`, `orElse`, `optionOr`, `isOk`,
`isErr`, `mapErr`, `andThen` and `resultOr`.

## Collections and absence

[Array](array.u) accepts `[T]` and `Array<T>`. [Dict](dict.u) accepts
`Dict<K, V>` and `dict<K, V>`. Both have `len`, `is_empty`, `get_option`,
`iter`, `shallow_copy`, `deep_copy`, `insert` and `clear`.

| Intent | Array | Dict |
| --- | --- | --- |
| Test a property | `contains`, `is_sorted` | `contains_key` |
| Read | `find_index` for an optional index, `index_of` for a required one | `get_or` for a fallback without insertion |
| Grow | `push`, `append`, `extend` | `get_or_insert` inserts only on a miss, `update` writes each pair |
| Remove | `pop_option`, `remove_at`, `remove_at_option` | `remove_option` |
| Change the order in place | `sort`, `reverse` | Insertion order |
| View the original slots | `as_reversed`, `as_sorted` | `as_items`, `as_values` |
| Return a shallow copy | `to_reversed`, `to_sorted` | `to_keys`, `to_items`, `to_values` |

Views read and write existing slots. Shallow copies have independent outer
slots and share nested values. Use `deep_copy()` to copy ordinary U data
recursively. See [what stays shared](../../docs/naming.md#know-what-stays-shared).

An array literal such as `[job]` keeps the original class instance.
`queue.push(job)` stores a copy of an ordinary U instance. Queries such as
`contains` compare the original objects. A U callback receiving an ordinary
instance by value gets its own copy. See [storing class instances](../../docs/collections.md#store-class-instances).

The older names `isEmpty`, `popOption`, `removeOption`, `containsKey`,
`getOption`, `setdefault` and `index` remain available.
`keys` is an alias of `to_keys`. Both `values` and `items` use ordinary
U snapshot semantics.

Keys can be `int`,
`bool` or `str`. Iteration yields `(key, value)` pairs in insertion order.
See [Working with collections](../../docs/collections.md) for examples of
cleaning text, building arrays and [updating a dictionary](../../docs/collections.md#updating-a-dictionary).

Prefer option-returning methods when a value can be absent. Their payload
distinguishes an explicitly stored `()` from a missing entry.

| Existing call | Migration | Missing item |
| --- | --- | --- |
| `a.pop()` | `a.pop_option()` | `None` on an empty array |
| `a.remove(i)` | `a.remove_at_option(i)` | `None` for an out-of-bounds index |
| `d.get(key)` | `d.get_option(key)` | `None` for a missing key |
| `d.remove(key)` | `d.remove_option(key)` | `None` for a missing key |

For compatibility, `a.pop()`, `d.get(key)` and `d.remove(key)` still yield
`()` on absence and have the dynamic result type `any`. `a.remove(i)`
returns `T` or reports a bounds error. Negative indexes count from the end
for indexing, `remove`, `removeOption` and `insert`. Inserting at `-1`
places an item before the last element. Inserting at the current length
appends an item. A direct lookup such as `d[key]` requires a present key.

[`d.get(key, fallback)`](../../docs/collections.md#look-up-a-key-with-a-fallback)
evaluates both positional arguments and returns the fallback only for an
absent key. A stored `()` is returned unchanged.

## Primitives and strings

[primitives.u](primitives.u) declares the linked primitive methods and
their operator implementations. Integers and floats support `add`, `sub`,
`mul`, `div`, `floordiv`, `rem`, `pow`, `eq`, `lt`, `le`, `gt`, `ge` and `neg`.
Integers also support `shl`, `shr` and `invert`. Both integers and booleans
support `bitand`, `bitor` and `bitxor` on matching types. Booleans also
support `and`, `or`, `eq` and `not`. Strings support `add`, `eq`, `lt`, `le`, `gt`, `ge`,
`len`, `is_empty`, `iter`, `split`, `split_lines`, `to_trimmed`, `to_lowercase`,
`to_uppercase`, `starts_with`, `ends_with`, `contains`, `to_replaced` and `join`.
The older names `isEmpty`, `splitlines`, `strip`, `lower`, `upper`, `startswith`,
`endswith` and `replace` still work.
String ordering uses the first differing Unicode scalar. A proper prefix
comes before the longer string, so `"a" < "ab" < "β"`. This order matches
`sorted`. See [str.u](str.u) for Unicode indexing rules.
String normalization, grapheme segmentation and locale-aware comparisons
are outside the current core API.

See [runtime semantics](../../docs/runtime.md) for checked examples,
numeric promotion, copying and reference lifetimes, slicing, iteration
and the execution engines.
