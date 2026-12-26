# Working with collections

Use arrays for ordered values, dictionaries for keyed storage and iterators for a single pass. The [core library](../stdlib/core/README.md) is available without an import. Run each example as a separate U program.

A dot call can invoke a method or a receiver-first function. `tokens.iter().map(str::toLowercase).collect()` opens a cursor, applies a string method to each token and collects the results. The qualified form `str::toLowercase` passes the method as a callable without binding a particular string.

## Clean text labels

```u
let manifest = "  Snow Owl \r\n\n FOX \n  Brown Bear  \n"
let labels = manifest.splitLines()
let names = labels.iter().map(str::toTrimmed).filter(()).map(str::toLowercase).collect()
assert(names == ["snow owl", "fox", "brown bear"])

let keys = [name.toReplaced(" ", "-") for name in names]
assert(",".join(keys) == "snow-owl,fox,brown-bear")
assert(keys[0].startsWith("snow") && keys[2].endsWith("bear"))
```

`splitLines()` treats CRLF as one line ending and handles Unicode line breaks. A final break ends the current line. `split()` groups runs of whitespace. A nonempty literal separator preserves empty fields. `maxSplit` limits cuts and accepts a negative value for no limit.

```u
assert("a,,b,".split(",") == ["a", "", "b", ""])
assert("  17  red   fox  ".split(maxSplit: 1) == ["17", "red   fox  "])
assert("Straße".toUppercase() == "STRASSE")
assert("βeta".contains("eta"))
```

Text indexing and iteration use Unicode scalars. Case conversion can change the length. `toReplaced` replaces non-overlapping matches. An empty search string inserts the replacement at every boundary. `separator.join(parts)` consumes any finite iterable of strings in order.

## Encode a token sequence

```u
let vocabulary = ["<unknown>", "fox", "owl"]
let tokens = ["owl", "fox", "yak"]
let ids = [vocabulary.findIndex(word).unwrapOr(0) for word in tokens]
assert(ids == [2, 1, 0])

ids.insert(0, 9)
ids.push(8)
assert(ids.getOption(-1) == Some(8))
assert(ids.removeAt(0) == 9)
assert(ids.popOption() == Some(8))
assert(ids.removeAtOption(10) == None)
```

`contains` checks membership. `indexOf` returns the first matching position or raises. `findIndex` returns `Option<int>`. For repeated lookups in a large vocabulary, build a [dictionary](#updating-a-dictionary) once.

## Pad and repeat sequences

Multiply an array, tuple or string by a signed integer on either side to repeat the sequence. A nonpositive count yields an empty sequence of the same kind.

```u
let ids = [7, 3, 5]
let width = 5
let tokens = ids[:width]
let padding = width - tokens.len()
let mask = [1] * tokens.len() + [0] * padding
tokens.extend([0] * padding)
assert(tokens == [7, 3, 5, 0, 0])
assert(mask == [1, 1, 1, 0, 0])

let batch = [tokens] * 2
batch[0][1] = 8
assert(batch[1] == tokens)
assert((1, 2) * 2 == (1, 2, 1, 2))
```

The slice also handles long inputs by truncating them. Repeated rows own independent copies of their nested native collections. Instances, explicit references and cursor handles retain identity. See [copy rules](runtime.md#copies-references-and-mutation).

## Extend an array from an iterable

`push` inserts one value. `extend` consumes one finite iterable. Both take their input positionally, return `()` and preserve references to existing slots.

```u
let ids = [10, 11]
let first = &ids[0]
ids.extend((12, 13))
ids.extend(i for i in range(14, 18) if i % 2 == 0)
Array::push(&ids, 18)
assert(ids == [10, 11, 12, 13, 14, 16, 18])
assert(*first == 10)

let labels: [(str, int)] = []
labels.extend({"fox": 1, "owl": 2})
assert(labels == [("fox", 1), ("owl", 2)])
```

A string yields scalars and a dictionary yields pairs. Ranges, generators, Python iterators and U iteration interfaces also work. `ids.extend(ids)` doubles the original contents. Extending a `[float]` with a range widens the integers.

U checks and buffers the batch before appending it. A failed pull or conversion discards the pending items. The source stays advanced and callback effects remain visible. For unbounded input, use a loop with `push`.

## Store class instances

An array literal such as `[job]` keeps the original instance. Methods that store arguments, including `push`, `insert` and `extend`, copy ordinary U instances. A callback taking a value receives its own copy. Pass an explicit reference to change the caller’s storage.

```u
class Task {
    let done = false
}

fn completed(task: Task) -> Task {
    task.done = true
    task
}

fn finish(task: &Task) {
    task.done = true
}

let job = Task()
let queue = [job]
queue.push(job)
assert(queue[0] == job && queue[1] != job)

let results = queue.iter().map(completed).collect()
assert(results[0].done && !job.done)
finish(&queue[1])
assert(queue[1].done && !job.done)

let copy = queue.shallowCopy()
copy[0].done = true
assert(job.done)
```

A plain binding of an instance keeps the same object. A method’s bound `self` also stays live. For an unbound class or core method, `Type::method(value, …)` supplies a value argument and `Type::method(&value, …)` shares the receiver. See [what stays shared](naming.md#know-what-stays-shared) for foreign handles and recursive copies.

## Keep a dictionary snapshot

```u
let counts = {"fox": 2, "owl": 1}
let keys = counts.toKeys()
let before = counts.toItems()
let totals = counts.asValues()
totals[1] += 3
counts.insert("bee", 4)

assert(counts["owl"] == 4)
assert(keys == ["fox", "owl"])
assert(before == [("fox", 2), ("owl", 1)])
assert(totals.len() == 2)
assert(counts.toValues() == [2, 4, 4])
```

`toKeys`, `toValues` and `toItems` give new outer slots in insertion order. Nested values stay shared. `values()` and `items()` take ordinary snapshots of native data. Use `deepCopy()` for independent ordinary U instances as well.

`asValues()` and `asItems()` expose [fixed-length views](runtime.md#collection-views). Writes reach the original slots. Replacing an item through `asItems()` requires the same key. New keys stay outside the view. Removing a captured key invalidates it.

## Look up a key with a fallback

| Call | When the key is missing |
| --- | --- |
| `table[key]` | Raises. |
| `table.getOption(key)` | Returns `None`. A stored unit is `Some(())`. |
| `table.get(key)` | Returns `()`. |
| `table.get(key, fallback)` | Returns the fallback, which may have another type. |
| `table.getOr(key, fallback)` | Returns a fallback of the value type and leaves the key absent. |
| `table.getOrInsert(key, fallback)` | Stores a copy of the fallback and returns the stored value. |

```u
let vocabulary = {"fox": 1, "owl": 2}
let words = "owl bee fox".split()
let ids = words.map(|word| vocabulary.getOr(word, 0)).collect()
assert(ids == [2, 0, 1])
assert(!vocabulary.containsKey("bee"))
assert(vocabulary.getOption("owl").isSome())
```

Both positional arguments run once, left to right, before lookup. A stored `()`, `false`, zero or empty string counts as a hit. `getOr` and `getOrInsert` check the fallback’s type even on a hit.

A method applied directly to a found entry can mutate the stored value. On a miss, `get` and `getOr` return a temporary fallback. Use `getOrInsert` when you need the change to persist.

## Updating a dictionary

```u
let positions: Dict<str, [int]> = {}
for index, word in enumerate(["red", "blue", "red"]) {
    positions.getOrInsert(word, []).push(index)
}

let before = positions["red"]
let add = positions.getOrInsert("red", []).push
add(3)
assert(before == [0, 2])
assert(positions["red"] == [0, 2, 3])
```

Saving a native array in a variable takes a snapshot. Saving a bound method keeps its original receiver even if the entry is later replaced. A failed chained call leaves any completed insertion in place.

`update` accepts one dictionary or a finite iterable of pairs. Repeated keys take the last supplied value. Replacing a value keeps the key’s position and any references to that slot. Removing and reinserting a key puts it last.

```u
let weights: Dict<str, float> = {"bias": 0.0}
let bias = &weights["bias"]
weights.update({"red": 0.5, "blue": 0.25})
weights.update(zip(["bias", "red", "bias"], [1, 2, 3], strict: true))
assert(*bias == 3.0)
assert(weights.toKeys() == ["bias", "red", "blue"])
assert(weights.removeOption("red") == Some(2.0))
```

Each row must unpack to two values. Use tuples for mixed key and value types. U buffers and checks the entries before applying them. A failure discards pending writes while preserving cursor advancement and callback effects. A retained Python dictionary supplies a snapshot of its entries. For other mappings, pass `mapping.items()`.

## Clearing an array or dictionary

`clear()` removes all entries, returns `()` and preserves the element types. Even a `const` binding can hold a mutable collection. References to removed slots become invalid. Existing iterators keep their snapshots.

```u
const counts = {"fox": 2}
let before = counts.iter()
counts.clear()
assert(counts.isEmpty())
assert(before.collect() == [("fox", 2)])
```

## Ordering and reversing

`sorted(items)` consumes a finite iterable into a new array. An optional `key` callback runs once per item in input order. The named flag `reverse: true` orders descending while keeping ties stable. `reversed(sequence)` opens a backward cursor over a snapshot of an array, tuple or string.

```u
let predictions = [("lynx", 91), ("owl", 52), ("fox", 91)]
fn score(row: (str, int)) -> int {
    row[1]
}

let ranked = sorted(predictions, key: score, reverse: true)
assert(ranked == [("lynx", 91), ("fox", 91), ("owl", 52)])
assert(predictions[1] == ("owl", 52))
let tail = reversed(ranked)
assert(next(tail) == ("owl", 52))
```

Numbers can mix integers and floats. Large integers retain precision, signed zeros tie and NaN raises during ordering. Strings use Unicode scalar order. Booleans order `false` before `true`. Each input or its keys must stay within one group.

`sort` and `reverse` reorder the array. On arrays with at least two elements they invalidate references and views of the affected slots. Running either method on a view reorders the view. A key callback that writes slots or changes the length aborts an in-place sort before it commits the new order. `isSorted` evaluates every key and checks adjacent pairs in linear time.

`asReversed` and `asSorted` select an order of live slots once. Subsequent writes keep that order. `toReversed` and `toSorted` create [shallow copies](naming.md#know-what-stays-shared). To reverse a finite stream, buffer it with `collect` first. For a countdown, use a negative `range` step.

## Combining iterables with zip

`zip` opens its inputs at the call, then pulls each row from left to right. A row is a tuple with one slot per input. The shortest input determines the number of complete rows. Use `strict: true` to catch unequal lengths as you read.

```u
let labels = ["fox", "owl"]
let scores = [0.75, 0.5]
let weights = [2.0, 0.5]
let rows = zip(labels, scores, weights, strict: true)
let weighted = [(label, score * weight) for label, score, weight in rows]
assert(weighted == [("fox", 1.5), ("owl", 0.25)])

let ids = range(5)
let pairs = zip(ids, ids)
assert(pairs.collect() == [(0, 1), (2, 3)])
assert(ids.next() == None)
```

In the final pull above, the first slot consumes `4` before the second slot encounters exhaustion. Those pulls stay consumed. Strict mode raises on an incomplete row. If the first input ends, it probes the others in order, stopping after the first extra item. Consume the whole iterator to check every length.

`zip()` yields no rows. `zip(items)` produces one-element tuples. `zip(...sources)` expands a collection of inputs. A fixed number of inputs gives an exact tuple type. A dynamic number gives `Iterator<any>`.

## Transform and filter a stream

`map` transforms one or more aligned inputs. `filter` keeps the original items whose predicate result converts to true. Both open the inputs at the call and invoke callbacks on demand. A U callback receives ordinary arguments by value.

```u
fn decode(row: str, label: int) -> ([float], int) {
    let pixels = [float(component) / 255.0 for component in row.split()]
    (pixels, label)
}

let lines = [" 0 255 ", "", "255 0", "255 255"]
let rows = lines.iter().map(str::toTrimmed).filter(())
let samples = rows.map(decode, [0, 1, 1], strict: true)
let batches = samples.batched(2)
assert(next(batches) == [([0.0, 1.0], 0), ([1.0, 0.0], 1)])
assert(next(batches) == [([1.0, 1.0], 1)])
```

`rows.map(decode, labels)` supplies `rows` as the first input to `map(decode, rows, labels)`. Multiple sources follow the [pull order of zip](#combining-iterables-with-zip), including its strict length check. A failed callback leaves the items it received consumed.

`filter((), rows)` applies the rules of [bool](../stdlib/core/README.md#explicit-conversions) directly to each row. Use a predicate such as `rows.filter(|row| row.len() > 1)` for a specific condition.

## Read until a sentinel

`iter(read, stop)` calls `read()` once per pull. The first equal result ends the stream and is consumed. The cursor never calls the supplier again after that.

```u
let source = iter([12, 8, 0, 99])
fn read() -> int {
    next(source, 0)
}

let packet = iter(read, 0)
assert(packet.collect() == [12, 8])
assert(packet.next() == None)
assert(next(source) == 99)
```

An identical class instance, iterator or retained Python object stops the cursor without invoking an equality method. A floating-point NaN never equals itself.

`next(cursor)` returns one item or raises on exhaustion. `next(cursor, fallback)` evaluates the fallback before the pull. `cursor.next()` returns `Some(item)` or `None`. A fallback only handles exhaustion. Errors propagate. A supplier, mapped stream or filter can be polled again after a callback fails, but a generator closed by its own error stays exhausted.

## Batching a stream

`batched(items, n)` produces fresh arrays of up to `n` items. The size must be positive. Empty input yields no batches. Each pull consumes at most one batch, so stopping early preserves the remaining cursor position.

```u
let source = range(7)
let batches = source.batched(3)
assert(next(batches) == [0, 1, 2])
assert(next(source) == 3)
assert(batches.collect() == [[4, 5, 6]])
```

Set `strict: true` to require full batches. A short final batch raises when requested. This failure or a source error closes the batch iterator. The shared source keeps its current position.

For PyTorch inputs of the same shape, pass each batch directly to `torch.stack`. This CPU example keeps the final partial batch.

```u scientific
use torch

let samples = (torch.tensor([float(i), 1.0]) for i in range(5))
let sizes = [torch.stack(rows).size(0) for rows in samples.batched(2)]
assert(sizes == [2, 2, 1])
```

## Consuming iterators

`collect` stores the remaining items of a finite stream in order. Reductions consume only as far as they need to. Native arrays and dictionaries supply snapshots. A generator, Python iterator or U cursor advances from its current position.

```u
let flags = (n > 1 for n in range(5))
assert(flags.anyOf())
assert(flags.collect() == [true, true])
assert(!anyOf([]) && allOf([]))

let predictions = [0.5, 0.75, 1.0]
let targets = [0.0, 1.0, 1.0]
let pairs = zip(predictions, targets, strict: true)
let loss = sum((p - t) * (p - t) for p, t in pairs)
assert(loss == 0.3125)
```

`anyOf` stops at the first true condition. `allOf` stops at the first false one. Native elements must be boolean. Foreign values use their own truth test.

`sum` adds left to right with checked integer overflow. A float promotes the running total. The optional starting value can be positional or named `start`. Empty input returns it unchanged. Use `sum(xs, start: 0.0)` for a floating-point result even on empty input. For large tensors, prefer the library’s reduction over iterating individual rows.

## Choosing the minimum or maximum

`min` and `max` accept one iterable or at least two positional candidates. A named `key` selects the comparison value. Ties return the first original winner. A single iterable also accepts `default` for empty input.

```u
let samples = [("lynx", 91), ("owl", 52), ("fox", 91)]
let rows = samples.iter()
let score = |row: (str, int)| row[1]
assert(max(rows, key: score) == ("lynx", 91))
assert(max(rows, key: score, default: ("empty", 0)) == ("empty", 0))
assert(min("blue", "red", "cat", key: len) == "red")
assert(max(9007199254740992.0, 9007199254740993) == 9007199254740993)
```

An empty input without a default raises. The fallback expression runs before the call and bypasses `key`. Use `min(rows, key: score)` for a collection of records. Expanding `...rows` with just one row instead passes that row as the input iterable.

Comparison groups follow the [ordering rules](#ordering-and-reversing). For extrema, a leading NaN stays first and a later NaN never replaces a number. Only the current winner and key need to survive between pulls. A failed key callback leaves the rest of the cursor available.
