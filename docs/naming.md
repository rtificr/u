# Naming U functions

Choose a name from the caller’s point of view. After the call, which object changed? Which data does the result still share? How does the caller handle absence or failure?

## Four ways to ask for order

| Expression | Original array | Result | Nested U data | Effect |
| --- | --- | --- | --- | --- |
| `rows.sort()` | Reordered in place | `()` | Original elements | `Mutates` |
| `rows.as_sorted()` | Same order | Fresh outer array | Shared with the original | `Shallow copy` |
| `rows.to_sorted()` | Same order | Fresh outer array | Recursively copied | `Deep copy` |
| `rows.is_sorted()` | Same order | `bool` | No result array | `Predicate` |

All four accept the keyword-only arguments `key:` and `reverse:`. Ordering is stable, including with `reverse: true`. The default compares numbers, strings or booleans within a single comparable group. A single NaN is rejected. For elements without a natural order, including nested arrays, supply a key even if the input is empty. Here the key is the first number in each row.

```u
let rows = [[2], [1]]
let view = rows.as_sorted(key: |row| row[0])
let copy = rows.to_sorted(key: |row| row[0])

view[0].push(9)
assert(rows == [[2], [1, 9]])
assert(copy == [[1], [2]])

view[1] = [7]
assert(rows[0] == [2])
assert(!rows.is_sorted(key: |row| row[0]))
rows.sort(key: |row| row[0])
assert(rows.is_sorted(key: |row| row[0]))
```

`as_sorted` allocates an outer array. Reordering the source leaves the new array’s order alone. Replacing an entire slot or adding an element affects only that outer array. Mutating a **shared element** through a slot is visible from either array.

A key runs once per element, in input order. Use a key without side effects. A failed comparison or a callback that writes the array’s slots or length aborts `sort` before it applies the new order. Any work the callback performed is still visible. Sorting two or more elements in place invalidates references to the **slots**.

Use `is_sorted` when you only need a boolean. It checks adjacent keys in linear time and leaves the array in place. It still evaluates the key for every element, even after finding an out-of-order pair.

## Choose a verb

Use `snake_case` for functions, methods, parameters and local variables. Use `PascalCase` for types, interfaces and enum variants. Keep conventional protocol names such as `iter`, `next` and `eq`, and keep a foreign library’s spelling when calling it directly.

| Caller intent | Naming convention | Examples |
| --- | --- | --- |
| Change the receiver | Use a direct action verb. Spell out what is removed or inserted. | `sort`, `reverse`, `clear`, `push`, `remove_at`, `get_or_insert` |
| Expose or project shared data | Use `as_`. Say which storage is new and which is shared. | `as_sorted`, `as_reversed`, `as_values`, `as_items` |
| Produce an independent representation | Use `to_`. Give the result type or transformed state. | `to_sorted`, `to_items`, `to_trimmed`, `to_uppercase` |
| Copy the same shape | Make the depth explicit. | `shallow_copy`, `deep_copy` |
| Read an existing property | Use a short noun or an unambiguous lookup. | `len`, `index_of`, `get_option` |
| Compute a derived result | Use the customary operation name. Describe cost and any consumed input. | `abs`, `sum`, `min`, `join`, `map_err` |
| Answer a question | Use `is_`, `has_`, `can_`, `should_` or a predicate verb. Return `bool`. | `is_empty`, `is_ok`, `contains_key`, `starts_with`, `ends_with` |
| Open or advance a cursor | Distinguish lazy iteration from collecting an array. | `iter`, `next`, `collect` |
| Handle absence | Use `_option` or `find_` for optional results. Use `_or` for an eager fallback and `_or_else` for a callback. | `pop_option`, `find_index`, `get_or`, `unwrap_or_else` |
| Recover from failure | Use `Result<T, E>` when callers need the reason. Document exceptions under **Errors**. | `is_err`, `map_err`, `and_then`, `or_else` |

A mutator may return the value it removes. `remove_at` both shortens the array and returns an element. A computed result may consume an input cursor. `sum` drains the remaining elements. Name the primary action and document the additional effects. Use `## @effect Mutates, Raises` or `## @effect Computes, Consumes` to make them searchable in the [API reference](documentation.md#describe-effects).

Run `ulang doc --check` to catch conflicting names, return types and effects. For example, a public `is_ready` returning `int` fails the check. To test what the implementation actually shares, write [documentation examples](documentation.md#check-and-test-documentation) that mutate a nested value and assert what changed.

## Know what stays shared

- `shallow_copy` creates fresh outer storage and shares nested elements. `as_reversed` reverses that outer order. `as_values` and `as_items` project dictionary entries in insertion order.
- `deep_copy` and the corresponding `to_` collection methods recursively copy U arrays, dictionaries, tuple and enum payloads, and ordinary U instances. Repeated links within the copied graph stay connected. Copying a U instance preserves cycles through that instance without rerunning its constructor. A direct cycle made only of native collections raises an error.
- Explicit references, callables, iterators, modules and foreign handles retain identity. A copied bound method still targets its original receiver. For an independent PyTorch tensor, call the library’s `clone()`. Autograd and tensor storage follow PyTorch’s rules. Use NumPy’s `copy()` for array storage.
- U bindings still follow [value semantics](runtime.md). Reading a nested native collection into a separate variable ordinarily copies it. A narrower type annotation can also detach dynamic storage so that writing through the result cannot violate the original type contract.
- The dictionary methods `values()` and `items()` carry the `Snapshot` label. They copy native collections and retain the identity of ordinary U objects. Use `as_values` to share nested arrays or `to_values` to copy U objects too.
- `sorted(items)` and `reversed(items)` remain useful for iterable workflows. `sorted` collects a finite input and orders the resulting values. `reversed` gives a backward cursor over a native sequence snapshot. Use an array method when the depth of the copy matters.

```u
let batches = {"train": [3, 4]}
let shared = batches.as_values()
let snapshot = batches.values()
let owned = batches.to_values()
shared[0].push(5)
assert(batches["train"] == [3, 4, 5])
assert(snapshot == [[3, 4]])
assert(owned == [[3, 4]])

let detached = shared[0]
detached.push(6)
assert(batches["train"] == [3, 4, 5])
```

### Sort batches containing Python objects

In a mixed batch, `to_sorted` copies the nested U arrays. The NumPy labels still share storage and the PyTorch tensor still participates in the original computation graph. This example runs on the CPU and requires NumPy and PyTorch.

```u scientific
use torch
use numpy as np

let features = torch.tensor([1.0, 2.0], requires_grad: true)
let labels = np.array([0, 1])
let rows = [(2, [0], features, labels), (1, [1], features, labels)]
let ordered = rows.to_sorted(key: |row| row[0])
ordered[0][1].push(9)
assert(rows[1][1] == [1])
ordered[0][3][1] = 7
assert(labels[1].item() == 7)
ordered[0][2].sum().backward()
assert(features.grad.tolist() == [1.0, 1.0])
```

Here `push(9)` affects only the copy. The label assignment reaches the original array, and `backward()` accumulates gradients on `features`. Use `labels.copy()` for independent NumPy storage. Use `features.clone()` for new tensor storage with gradient tracking, or `features.detach().clone()` to start from a copy without a connection to the old graph.

## Distinguish reading from inserting

`get_option` distinguishes a missing key from a stored `()`. `get_or` leaves a missing key absent. `get_or_insert` makes the fallback part of the dictionary on a miss. Both operations evaluate the fallback eagerly and check it against the dictionary’s value type even on a hit. The two-argument `get` also supports a fallback with a different type.

```u
let groups: Dict<str, [int]> = {}
assert(groups.get_or("test", []) == [])
assert(!groups.contains_key("test"))
groups.get_or_insert("test", []).push(12)
assert(groups.get_option("test") == Some([12]))
assert(groups.remove_option("test") == Some([12]))
assert(groups.is_empty())
```

A chained call on a found value can mutate that value, as in `groups.get_or("test", []).push(13)`. On a miss it would edit a temporary array. Prefer `get_or_insert` when the change must persist.

## Separate a failed search from an invalid index

```u
let labels = ["red", "blue", "red"]
assert(labels.contains("red"))
assert(labels.index_of("red") == 0)
assert(labels.find_index("green").is_none())
assert(labels.get_option(-1).unwrap_or("missing") == "red")

assert(labels.remove_at_option(9) == None)
assert(labels.remove_at(1) == "blue")
assert(labels.pop_option() == Some("red"))
```

`index_of` raises when a value is absent. `find_index` returns `Option<int>`. `remove_at` names a position, so `remove_at(1)` always selects the second slot. `remove_at_option` leaves the array unchanged when that slot is missing.

## Prefer the explicit names in new code

Existing U programs can keep the earlier spellings. A direct alias has the same behavior. Where behavior differs, choose the row that matches your intent.

| Earlier spelling | Preferred spelling or choice |
| --- | --- |
| `isEmpty`, `containsKey` | `is_empty`, `contains_key` |
| Array `append` | `push` for one element |
| `index` | `index_of` for a required match or `find_index` for an optional match |
| Array `remove`, `removeOption`, `popOption` | `remove_at`, `remove_at_option`, `pop_option` |
| Dict `getOption`, `removeOption`, `setdefault` | `get_option`, `remove_option`, `get_or_insert` |
| Dict `get(key, fallback)` | `get_or(key, fallback)` for a same-type fallback |
| Dict `keys`, `values`, `items` | `to_keys` for immutable keys. Choose `as_values` or `to_values`, `as_items` or `to_items` according to sharing. |
| `strip`, `lower`, `upper`, `replace` | `to_trimmed`, `to_lowercase`, `to_uppercase`, `to_replaced` |
| `splitlines`, `startswith`, `endswith` | `split_lines`, `starts_with`, `ends_with` |
| `isSome`, `isNone`, `isOk`, `isErr` | `is_some`, `is_none`, `is_ok`, `is_err` |
| `Result.mapErr`, `Result.andThen`, `Option.orElse` | `map_err`, `and_then`, `or_else` |
| `optionOr`, `resultOr` | `option_or`, `result_or` or the receiver’s `unwrap_or` |

Legacy `pop()`, `d.get(key)` and `d.remove(key)` use `()` for absence and return `any`. Switching to their `_option` forms requires handling `Some` and `None`. Leave Python objects and their methods alone when migrating U code.

Look up any contract with `ulang doc --std Array.sort` or browse related functions with `ulang doc --std --open`. The [collection guide](collections.md) shows longer workflows.
