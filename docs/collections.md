# Working with collections

These examples use the built-in [U core library](../stdlib/core/README.md). Run each block as its own script with `ulang run`.

## Clean text labels

```u
let manifest = "train | Snow Fox\r\ntest | Lynx\ntrain | Élan\n"
let labels: [str] = []
for row in manifest.split_lines() {
    let (split, name) = row.split("|")
    if split.to_trimmed() != "train" { continue }
    labels.push(name.to_trimmed().to_lowercase().to_replaced(" ", "_"))
}
assert(labels == ["snow_fox", "élan"])
assert(labels[0].starts_with("snow") && labels[0].ends_with("fox"))
assert(labels[0].contains("_"))
assert(" / ".join(labels).to_uppercase() == "SNOW_FOX / ÉLAN")
```

* `split()` skips leading and trailing whitespace and groups runs of Unicode whitespace. `split(sep)` uses a literal, nonempty separator and preserves empty fields. For example, `"a,,b,".split(",")` yields `["a", "", "b", ""]`.
* `maxsplit` limits the number of cuts. A negative limit means no limit. `split((), 1)` and `split(maxsplit: 1)` leave the tail after the first word intact, including trailing whitespace.
* `split_lines()` handles LF, CR, CRLF and Unicode line boundaries. A final line break ends the last line. An empty string yields an empty array.
* `to_trimmed()` removes surrounding whitespace. `to_lowercase()` and `to_uppercase()` use Unicode case mappings, which can change the number of characters.
* `starts_with(prefix)`, `ends_with(suffix)` and `contains(part)` compare exact text. `to_replaced(old, new)` replaces every non-overlapping match. An empty `old` inserts `new` at each character boundary, including both ends.
* `separator.join(parts)` combines any finite iterable of strings in order. A string source yields its Unicode scalars. The method consumes a generator once and stops at the first invalid element. An empty iterable produces `""`.

```u
let header = "  label\t  Sample A  "
let field, description = header.split(maxsplit: 1)
assert(field == "label" && description == "Sample A  ")
let tags = " A　B  C\tD ".split()
let summary = " / ".join(word.to_lowercase() for word in tags if word != "B")
assert(summary == "a / c / d")
assert("one::two::three".split(sep: "::", maxsplit: 1) == ["one", "two::three"])
```

## Encode a token sequence

```u
let vocabulary = ["<pad>", "red", "blue", "green"]
let words = ["red", "blue", "red"]
let ids = [vocabulary.index_of(word) for word in words]
ids.extend([0, 0])
assert(ids == [1, 2, 1, 0, 0])
assert(ids.index_of(1) == 0)
ids.reverse()
assert(ids == [0, 0, 1, 2, 1])
```

`index_of(value)` returns the first matching zero-based position. It uses the same equality as `contains(value)` and reports an error if the value is absent.

`push(value)` (also called `append(value)`) adds one item. It preserves references to existing slots. `reverse()` changes the array in place. For arrays with two or more elements it invalidates existing references to slots. Both methods return `()`.

## Pad and repeat sequences

Multiply an array, tuple or string by an `int` on either side to repeat the whole sequence. A zero or negative count gives an empty sequence of the same kind. For example, pad a sequence of token IDs and build a matching attention mask.

```u
let ids = [101, 7, 102]
let width = 5
let padding = width - len(ids)
let padded = ids + [0] * padding
let mask = [true] * len(ids) + [false] * padding
assert(padded == [101, 7, 102, 0, 0])
assert(mask == [true, true, true, false, false])
assert("█" * len(ids) + "·" * padding == "███··")
```

If `width` is shorter than the input, the negative count adds no padding. Use a slice such as `ids[:width]` when you also want to truncate long inputs.

Repeated rows are independent snapshots of their [collection values](runtime.md#copies-references-and-mutation). Modifying one row leaves the others and the input unchanged. Class instances and explicit references keep their identity. Copies of a row containing an iterator advance the same cursor.

```u
let row = [101, 7, 102]
let batch = 2 * [row]
batch[0][1] = 8
assert(batch == [[101, 8, 102], [101, 7, 102]])
assert(row == [101, 7, 102])
```

Use `+` to concatenate tuples. The [type system](type-system.md#collections-copies-and-references) tracks the individual positions of small, fixed shapes.

```u
let images = (8, 3)
let spatial = (224,) * 2
let shape: (int, int, int, int) = images + spatial
assert(shape == (8, 3, 224, 224))
```

## Extend an array from an iterable

Use `array.extend(items)` to append the items of one finite iterable in order. Pass the source positionally. A range, tuple, generator, Python iterator or U implementation of `Iterable` or `Iterator` works directly. Strings yield Unicode scalars and U dictionaries yield key-value pairs in insertion order.

```u
let ids = [101]
let first = &ids[0]
ids.extend((12, 13))
ids.extend(i for i in range(14, 18) if i % 2 == 0)
ids.extend(range(2))
assert(ids == [101, 12, 13, 14, 16, 0, 1])
assert(*first == 101)

let labels: [(str, int)] = []
labels.extend({"fox": 1, "owl": 2})
assert(labels == [("fox", 1), ("owl", 2)])
```

`extend` returns `()` and preserves references to existing slots. Extending an array with itself doubles its original contents. Each item follows [U’s copy rules](runtime.md#copies-references-and-mutation) and must fit the destination element type. For example, extending a `[float]` with a range converts the integers to floats.

U buffers the batch until the source is exhausted. If a pull or conversion fails, none of the buffered items are appended. The iterator stays advanced and any changes made by callbacks remain visible. Use a loop with `append` to process an unbounded source or make each item visible immediately.

## Store class instances

An array literal such as `[job]` keeps the original instance. Methods that store arguments, including `push`, `append`, `insert` and `extend`, take values by copy. A shallow copy of the array shares its existing elements.

```u
class Task {
    let done: bool = false
}

fn completed(task: Task) -> Task {
    task.done = true
    task
}

let job = Task()
let queue = [job]
queue.push(job)
assert(queue[0] == job)
assert(queue[1] != job)
assert(queue.contains(job))

let results = collect(map(completed, queue))
assert(results[0].done && !queue[0].done)

let copy = queue.shallow_copy()
copy[0].done = true
assert(job.done && !queue[1].done)
```

The callback `completed` receives its own copy of each task. To edit a stored task through a function, declare a `&Task` parameter and pass `&queue[0]`. The [runtime guide](runtime.md#copies-references-and-mutation) explains how copying works for nested classes and references.

## Keep a dictionary snapshot

```u
let counts = {"fox": 2, "owl": 1}
let names: [str] = counts.to_keys()
let totals: [int] = counts.to_values()
let before: [(str, int)] = counts.to_items()
counts["fox"] += 1
counts.insert("bee", 4)
assert(names == ["fox", "owl"])
assert(totals == [2, 1])
assert(before == [("fox", 2), ("owl", 1)])
assert(counts.to_items() == [("fox", 3), ("owl", 1), ("bee", 4)])
```

`to_keys()`, `to_values()` and `to_items()` return new arrays in insertion order. Updating an existing key keeps its position. Removing a key and inserting it again puts it last.

These shallow copies have independent outer slots and share nested values. Use `d.to_values().deep_copy()` to isolate nested U data. The older `keys()` is an alias of `to_keys()`. Both `values()` and `items()` take ordinary [U snapshots](runtime.md#copies-references-and-mutation).

Use `as_values()` or `as_items()` for a [fixed-length view](runtime.md#collection-views) of the current entries. Assigning through `as_items()` requires a pair with the same key. Later insertions stay outside the view. Removing a captured key invalidates it.

## Look up a key with a fallback

Use `d.get_or(key, fallback)` to supply a value of the dictionary’s element type for a missing key. For example, a tokenizer can map unfamiliar words to the ID of its unknown token.

```u
let vocabulary = {"<unk>": 0, "red": 1, "blue": 2}
let unknown = vocabulary["<unk>"]
let ids: [int] = [vocabulary.get_or(word, unknown) for word in ["blue", "teal", "red"]]
assert(ids == [2, 0, 1])
assert(!vocabulary.contains_key("teal"))

let seen: dict<str, ()> = {"fox": ()}
let found = (seen.get("fox", 7), seen.get("owl", 7))
assert(found == ((), 7))
assert(seen.get_option("fox") == Some(()))
assert(seen.get_option("owl") == None)
```

Both arguments are positional and run once from left to right, even when the key exists. The lookup happens after both evaluations. A stored `()`, `false`, zero or empty string counts as a hit. A hit returns the stored instance. A miss returns the fallback passed by value and leaves the key absent. For an ordinary U class, that fallback is a copy. Saving either result to a variable copies native collections and keeps explicit references.

When `get_or` or `get` finds a key, an immediate method call or subscript can update the stored value, just like `d[key]`. When the key is missing, it operates on the temporary fallback. Use `get_or_insert` to keep a new bucket.

`get_or` checks the fallback against the value type even when the key exists. For a fallback with another type, use `d.get(key, fallback)`. Its result can have either type, like an `if` expression. The one-argument form `d.get(key)` keeps its dynamic result type `any` and yields `()` when the key is absent. Choose `d.get_option(key)` to distinguish absence from a stored `()`, or `d[key]` to require a hit.

## Updating a dictionary

Use `d.get_or_insert(key, default)` to insert a value only when a key is missing. It returns the existing or newly stored value. A tokenizer can assign a stable ID on the first occurrence of each word.

```u
let vocabulary: dict<str, int> = {}
let words = ["red", "blue", "red", "green"]
let ids = [vocabulary.get_or_insert(word, vocabulary.len()) for word in words]
assert(ids == [0, 1, 0, 2])
assert(vocabulary.to_items() == [("red", 0), ("blue", 1), ("green", 2)])
```

Both arguments are required and positional. The default is evaluated and checked against the value type even on a hit. On a miss, `get_or_insert` (also called `setdefault`) stores a copy of the default, including ordinary U instances. A method or subscript applied directly to the result operates on the stored entry. The following loop builds an index of word positions.

```u
let positions: dict<str, [int]> = {}
for i, word in enumerate(["red", "blue", "red"]) {
    positions.get_or_insert(word, []).push(i)
}
assert(positions["red"] == [0, 2])

let snapshot = positions.get_or_insert("red", [])
let add = positions.get_or_insert("red", []).push
add(3)
positions.get_or("blue", []).push(4)
assert(positions["red"] == [0, 2, 3])
assert(positions["blue"] == [1, 4])
assert(snapshot == [0, 2])
```

Saving the array or dictionary in a variable takes a snapshot. A saved method like `add` holds its original receiver even if the key is later replaced or removed. A failure in a chained method leaves any completed insertion in place.

`d.update(items)` takes one positional argument, either a dictionary or a finite iterable of key-value pairs. Each pair must unpack to exactly two values. The method copies ordinary U instances into the dictionary. For reusable rows with different key and value types, use tuples such as `[("red", 0.5), ("blue", 0.25)]` so the checker can track each field. The method returns `()`. Updating an existing key keeps its position and any live references to that slot. For repeated keys, the last value wins.

```u
let weights: dict<str, float> = {"bias": 0.0}
let bias = &weights["bias"]
weights.update({"red": 0.5, "blue": 0.25})
weights.update(zip(["bias", "red", "bias"], [1, 2, 3], strict: true))
assert(*bias == 3.0)
assert(weights.to_keys() == ["bias", "red", "blue"])
assert(weights["red"] == 2.0)
```

U buffers and checks every pair before writing. If the source raises an error, a row has the wrong length, or a key or value fails its type check, no buffered entries are written. The input cursor stays advanced and any changes made by callbacks remain visible. An exact Python dictionary supplies a snapshot of its entries. For other Python mappings pass `mapping.items()`.

## Clearing an array or dictionary

`clear()` removes all entries in place and returns `()`. It works on a `const` collection because the binding stays intact. The collection keeps its element types. Existing iterators retain their snapshots. References to removed slots become invalid, even if you later insert the same key or refill the same array index.

```u
const ids = [1, 2]
const counts = {"fox": 2}
let before = counts.iter()
ids.clear()
counts.clear()
assert(ids.is_empty() && counts.is_empty())
assert(collect(before) == [("fox", 2)])
```

## Ordering and reversing

Rank a list of predictions while keeping the original order of equal scores.

```u
let predictions = [("lynx", 91), ("owl", 52), ("fox", 91)]
fn score(row: (str, int)) -> int: row[1]
let ranked: [(str, int)] = sorted(predictions, key: score, reverse: true)
assert(ranked == [("lynx", 91), ("fox", 91), ("owl", 52)])
assert(predictions[1] == ("owl", 52))
assert(sorted(["red", "ox", "owl"], key: len) == ["ox", "red", "owl"])
assert(sorted(x * x for x in range(2, -3, -1)) == [0, 1, 1, 4, 4])
```

`sorted(items)` consumes a **finite iterable** and returns a new array. Pass the input positionally. The optional named arguments are `key`, a callable accepting one item, and `reverse`, a boolean that defaults to false. Sorting is stable in both directions. Reversing an already sorted array would also reverse the ties.

The values, or the keys if supplied, must all belong to one group.

* Integers and floats can mix. Large integers retain their precision. Positive and negative zero tie. NaN raises a diagnostic.
* Strings use Unicode scalar order, with no case folding or locale rules.
* Booleans sort false before true.

For records, U objects or foreign objects, provide a key that returns one of these native scalar types. `sorted` consumes the input before calling the key once per item in input order. If a callback fails or returns an invalid key, sorting stops. Effects from earlier calls remain visible.

On an array, `sort()` and `reverse()` reorder the original. With two or more elements they invalidate references and views of the affected slots. Calling either method on a view reorders only the view.

A key callback that writes to the slots or changes the length aborts `sort()` before it applies the new order. `is_sorted()` checks adjacent keys in linear time and evaluates every key, even after finding an out-of-order pair.

`as_reversed()` and `as_sorted()` select the order of the original slots once. Replacing a value through either the view or the source updates the same slot and preserves that order. `to_reversed()` and `to_sorted()` return [shallow copies](naming.md#know-what-stays-shared) with independent slots and shared nested values.

```u
let rows = [[1], [2], [3]]
let tail: Iterator<[int]> = reversed(rows)
rows[2].push(99)
assert(tail.next() == Some([3]))
assert(collect(tail) == [[2], [1]])
assert(collect(reversed("u🌿π")) == ["π", "🌿", "u"])
assert(collect(reversed((1, 2))) == [2, 1])
```

`reversed(sequence)` takes a snapshot of a native array, tuple or string at the call, then yields one item at a time from the back. Nested collections follow [U value semantics](runtime.md). References and objects retain their identity. Strings yield Unicode scalars, including separate combining marks.

A cursor can be unbounded, so `reversed` rejects iterators instead of silently exhausting them. For a finite stream use `reversed(collect(stream))` to buffer its remaining items explicitly. To count down without buffering, use a negative step such as `range(9, -1, -1)`. To change an array in place, call `rows.reverse()`.

## Combining iterables with zip

Use `zip` to line up predictions, labels and weights. It opens each input at the call and pulls one row at a time from left to right. Set the keyword-only flag `strict: true` to detect missing or extra samples. To check every length, consume the entire iterator.

```u
let labels = ["fox", "owl"]
let scores = [0.75, 0.5]
let weights = [2.0, 0.5]
let rows: Iterator<(str, float, float)> = zip(labels, scores, weights, strict: true)
let weighted = [(label, s * w) for label, s, w in rows]
assert(weighted == [("fox", 1.5), ("owl", 0.25)])

assert(zip().next() == None)
assert(collect(zip([7])) == [(7,)])
let stream = range(6)
assert(collect(zip(stream, stream, stream)) == [(0, 1, 2), (3, 4, 5)])
```

With no inputs, `zip()` yields no rows. A single input produces one-element tuples such as `(7,)`. Each additional input adds a field. Existing cursors stay live, even when the same cursor appears multiple times. Native arrays and dictionaries use their usual iteration snapshots.

By default, `zip` stops at the first exhausted input. Values already pulled from earlier inputs in that row stay consumed. With `strict: true`, a shorter input raises an error at that pull. If the first input ends, `zip` probes the others in order until it finds an extra value or confirms that all have ended. It consumes that extra value and leaves later inputs untouched.

```u
let ids = range(4)
let rows = zip(ids, ["fox"], strict: true)
assert(rows.next() == Some((0, "fox")))
let detail = try {
    rows.next()
    ""
} except as message { message }
assert(detail == "zip() argument 2 is shorter than argument 1")
assert(ids.next() == Some(2))
```

A strict mismatch leaves the cursors at their new positions. Retrying can report another mismatch. Once the adapter returns `None`, further calls return `None` without pulling again.

Use `zip(...sources)` to expand a collection of inputs. A known number of inputs gives an exact tuple type, including through a fixed positional callback. When the spread length is dynamic, the result is `Iterator<any>`. Each row still contains one value per input.

## Transform and filter a stream

Use `map(function, items)` to transform each item and `filter(predicate, items)` to keep matching items. Both return lazy iterators. They open their inputs at the call and invoke callbacks only when you ask for output. Native collections supply snapshots. Passing an existing cursor shares its current position.

A U callback taking an ordinary class instance by value receives a copy. See [the task example](#store-class-instances).

For example, suppose each nonblank input line contains two pixel intensities and has one class label. Strip whitespace, skip empty lines and normalize each pixel to the interval from zero to one. Requesting the first batch decodes just two samples.

```u
let lines = [" 255,0 ", "", "0,255", "  ", "255,255"]
let records = filter((), map(|line| line.to_trimmed(), lines))
fn sample(row: str, label: int) -> ([float], int) {
    let pixels = [float(value) / 255.0 for value in row.split(",")]
    (pixels, label)
}
let training = map(sample, records, [1, 0, 1], strict: true)
let batches = batched(training, 2)
assert(next(batches) == [([1.0, 0.0], 1), ([0.0, 1.0], 0)])
assert(next(batches) == [([1.0, 1.0], 1)])
assert(batches.next() == None)
```

With multiple inputs, `map` calls the function once per complete row, passing one positional argument from each input. It follows the [same pull order as zip](#combining-iterables-with-zip). The default stops at the shortest input. Set the keyword-only boolean `strict: true` to catch missing or extra labels as you consume the stream. A length error numbers the iterables starting at one. Items already pulled stay consumed. Once the mapped stream reports exhaustion, further pulls leave all its inputs untouched.

`filter` tests the callback result with the rules of [`bool`](../stdlib/core/README.md#explicit-conversions). Passing `()` as the predicate tests each item directly. For a sequence of names, `filter((), names)` skips empty strings and `filter(|name| len(name) > 1, names)` keeps strings with at least two characters.

## Read until a sentinel

`iter(read, stop)` calls `read()` once per pull. The first result equal to `stop` ends the stream. That result is consumed and the supplier is never called again by this cursor.

Returning the same class instance, iterator or retained Python object as the sentinel stops the stream by identity, without calling an equality method. Native floats compare by value. A NaN never equals itself, so choose another sentinel for floating-point data.

```u
let source = iter([7, 9, 0, 12])
fn read() -> int: next(source, 0)
let chunk = iter(read, 0)
assert(collect(chunk) == [7, 9])
assert(next(chunk, -1) == -1)
assert(next(source) == 12)
```

`next(cursor)` returns an item or raises `next: iterator is exhausted`. Use `next(cursor, fallback)` for a default on exhaustion, or `cursor.next()` for `Some(item)` or `None`. The fallback expression runs before the pull, even when an item is available. Pass a cursor, such as `iter(rows)`, to keep your place between calls.

A fallback handles only exhaustion. If a callback fails, the error propagates and the input items it received stay consumed. You can pull from `map`, `filter` or a supplier cursor again. An underlying generator that closed on its own error stays exhausted.

```u
let ids = map(int, ["17", "invalid", "23"])
assert(next(ids) == 17)
let failed = try { next(ids, -1); false } except { true }
assert(failed && next(ids, -1) == 23)
assert(next(ids, -1) == -1)
```

## Batching a stream

`batched(items, n)` groups consecutive items into fresh arrays. Both arguments can be named. The size `n` must be a positive integer. An empty input yields no batches. Each pull reads just enough values to fill one batch, so stopping early leaves a shared cursor ready for the next item.

```u
let source = range(7)
let batches = batched(source, n: 3)
assert(batches.next() == Some([0, 1, 2]))
assert(source.next() == Some(3))
assert(collect(batches) == [[4, 5, 6]])
```

For model evaluation, pair predictions with targets before batching. Here `zip` checks that the two streams have the same length. The last batch has just one sample, and its squared error still counts.

```u
let predictions = [0.75, 0.5, 0.0, 0.75, 1.0]
let targets = [1.0, 0.0, 0.0, 1.0, 1.0]
let pairs = zip(predictions, targets, strict: true)
let batches: Iterator<[(float, float)]> = batched(pairs, 2)
let losses = [sum((p - y) * (p - y) for p, y in batch) for batch in batches]
assert(losses == [0.3125, 0.0625, 0.0])
```

When a generator yields PyTorch tensors of the same shape, pass each array straight to `torch.stack`. The final tensor below has one row.

```u scientific
use torch

let samples = (torch.tensor([float(i), 1.0]) for i in range(5))
let sizes = [torch.stack(rows).size(0) for rows in batched(samples, 2)]
assert(sizes == [2, 2, 1])
```

Set the keyword-only option `strict: true` when every batch must be full. Requesting a short final batch then raises `batched(): incomplete batch`. A failure from the source itself propagates unchanged. Either error closes the batch iterator. A shared source cursor keeps its current position.

```u
let batches = batched(range(3), 2, strict: true)
assert(batches.next() == Some([0, 1]))
let detail = try {
    batches.next()
    ""
} except as message { message }
assert(detail == "batched(): incomplete batch")
assert(batches.next() == None)
```

The source follows the same rules as `iter`. Arrays and dictionaries use a snapshot. Existing generators, Python iterators and U iterators advance lazily. Each returned array owns its native collections. References and class instances keep their identity.

## Consuming iterators

Use `collect(items)` to keep the remaining values as an array. The other consumers fold the stream as they pull from it. They accept the same iterable sources as `for`, including Python iterators, U classes implementing `Iterable` or `Iterator`, and generators.

```u
let predicted = [2, 0, 1, 1]
let expected = [2, 1, 1, 1]
let hits = sum(1 for (p, y) in zip(predicted, expected) if p == y)
assert(hits == 3)
let mistakes = collect(i for (i, (p, y)) in enumerate(zip(predicted, expected)) if p != y)
assert(mistakes == [1])

let weights = [0.5, 1.0, 0.25]
assert(sum(weights, start: 0.25) == 2.0)
assert(min(weights) == 0.25 && max(weights) == 1.0)
assert(all_of(w > 0.0 for w in weights))
```

* `collect` preserves order, including dictionary `(key, value)` pairs. It returns an empty array for an exhausted iterator. Only collect finite inputs that fit in memory.
* `sum` adds from left to right. The optional second argument can be positional or named `start`. An empty input returns the start value, which defaults to integer zero. Integer addition checks for overflow. Mixing integers and floats promotes the running total to float. For a possibly empty array of floats and an integer start, the result can be `int | float`. Use `sum(xs, 0.0)` for a floating result even when `xs` is empty. Foreign numeric objects use the existing Python addition and reflected addition operators. For a large tensor, prefer the library’s own reduction to iterating over rows.
* `min` and `max` keep the first tied winner. See [Choosing the minimum or maximum](#choosing-the-minimum-or-maximum) for the optional key and empty-input fallback.
* `any_of` stops at the first true condition. `all_of` stops at the first false one. They follow U condition rules, so a native element must be a boolean. Foreign values use their own truth test. `any` remains the dynamic type.

An existing cursor advances only through the last value needed. With a generator, later expressions stay unevaluated until you request another item.

```u
let flags = (n > 1 for n in range(5))
assert(any_of(flags))
assert(collect(flags) == [true, true])
assert(!any_of([]))
assert(all_of([]))
assert(sum([], 3) == 3)
```

## Choosing the minimum or maximum

To keep the best training example from a stream, pass the stream once and name the score function with `key`. U calls it once per item and returns the first original item with the winning score.

```u
let samples = [("lynx", 91), ("owl", 52), ("fox", 91)]
let rows = (sample for sample in samples)
let best = max(rows, key: |sample: (str, int)| sample[1])
assert(best == ("lynx", 91))
assert(max(rows, key: |sample: (str, int)| sample[1], default: ("empty", 0)) == ("empty", 0))

assert(min("blue", "red", "cat", key: len) == "red")
assert(max(9007199254740992.0, 9007199254740993) == 9007199254740993)
assert(min(["β", "b", "ab"]) == "ab")
assert(max(false, true))
```

Call `min` or `max` with one iterable or at least two positional values. Both forms accept the named argument `key`. Only the iterable form accepts `default`. An empty iterable raises an error when no default is supplied. Like any argument, the default expression runs before the call. The key is never applied to the fallback, which may have its own type.

To compare rows, pass the collection directly as `min(rows, key: |row| row[-1])`. With `min(...rows, key: ...)`, a one-row array passes a single iterable, so U compares the fields of that row. With two or more rows it compares the rows themselves. A spread of unknown length can therefore produce a union of result types.

U 0.2 allows integers and floats in the same comparison. Large integers keep their precision, and the winning value retains its original type. Strings compare in Unicode scalar order. Booleans compare with false before true. The values, or their keys, must belong to one of these three groups. Earlier versions required all integers or all floats.

A tie keeps the earlier item, including on positive and negative zero. A leading NaN stays first and a later NaN never replaces a number. For a generator or cursor, the consumer retains only the winner and its score between pulls. A failing callback stops the call immediately, leaving the rest of the cursor available.
