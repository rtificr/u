# Naming U functions

Choose a name from the caller’s point of view. After the call, which object changed? Which data does the result still share? How does the caller handle absence or failure?

## Choose a verb

Use `snake_case` for functions, methods, parameters and local variables. Use `PascalCase` for types, interfaces and enum variants. Keep conventional protocol names such as `iter`, `next` and `eq`, and keep a foreign library’s spelling when calling it directly.

| Caller intent | Naming convention | Examples |
| --- | --- | --- |
| Change the receiver | Use a direct action verb. Spell out what is removed or inserted. | `push`, `remove_at`, `get_or_insert`, `clear`, `reverse`, `sort` |
| Return a collection view | Use `as_`. Say which source slots the caller can read and write. | `as_values`, `as_items`, `as_reversed`, `as_sorted` |
| Return a new representation | Use `to_`. Collection results are shallow copies with independent outer slots. | `to_values`, `to_trimmed`, `to_uppercase`, `to_sorted` |
| Copy the same shape | Make the depth explicit. | `shallow_copy`, `deep_copy` |
| Read an existing property | Use a short noun or an unambiguous lookup. | `len`, `index_of`, `get_option` |
| Compute a derived result | Use the customary operation name. Describe cost and any consumed input. | `abs`, `sum`, `min`, `join`, `map_err` |
| Answer a question | Use `is_`, `has_`, `can_`, `should_` or a predicate verb. Return `bool`. | `is_empty`, `is_ok`, `contains_key`, `starts_with`, `is_sorted` |
| Open or advance a cursor | Distinguish lazy iteration from collecting an array. | `iter`, `next`, `collect` |
| Handle absence | Use `_option` or `find_` for optional results. Use `_or` for an eager fallback and `_or_else` for a callback. | `pop_option`, `find_index`, `get_or`, `unwrap_or_else` |
| Recover from failure | Use `Result<T, E>` when callers need the reason. Document exceptions under **Errors**. | `is_err`, `map_err`, `and_then`, `or_else` |

A mutator may return the value it removes. `remove_at` both shortens the array and returns an element. A computed result may consume an input cursor. `sum` drains the remaining elements. Name the primary action and document the additional effects. Use `## @effect Mutates, Raises` or `## @effect Computes, Consumes` to make them searchable in the [API reference](documentation.md#describe-effects).

Run `ulang doc --check` to catch conflicting names, return types and effects. For example, a public `is_ready` returning `int` fails the check. To test what the implementation actually shares, write [documentation examples](documentation.md#check-and-test-documentation) that mutate a nested value and assert what changed.

## Know what stays shared

Name a mutator for what it changes. A method can edit its receiver through `self`. A function that edits a caller’s `Counter` takes a `&Counter` parameter. A plain `Counter` parameter receives a copy, including the instance’s nested U data. The [class example](type-system.md#classes-interfaces-and-operators) shows both forms.

Binding an existing instance with `let alias = count` keeps the same object. Binding an array to a new name copies its native contents and keeps its class elements. Passing the array to a U function by value also copies ordinary class elements. See [copy rules](runtime.md#copies-references-and-mutation) for shared links and handles.

An `as_` collection method returns a **view** of the original slots. Here the first slot in the view is the last slot in `ids`. Edits through the view or a reference reach `ids` and leave the plain copy unchanged.

```u
let ids = [10, 20, 30]
let view = ids.as_reversed()
let copy = view
view[0] = 31
assert(ids[2] == 31)
let original = &ids
original[2] = 32
assert(view[0] == 32)
assert(copy == [30, 20, 10])
```

Pass `&view` to let a function edit the original slots. Views have a fixed length. You can replace values and reorder the view. Removing a captured slot from the source invalidates the view. See [collection views](runtime.md#collection-views) for slice assignments and dictionary keys.

A **shallow copy** (`to_` or `shallow_copy()`) has its own outer slots. Replacing a slot affects only the copy. Editing a nested collection through that slot changes the shared value. Use `deep_copy()` when nested U data must change independently.

```u
let batches = {"train": [3, 4]}
let values = batches.to_values()
let independent = values.deep_copy()
values[0].push(5)
assert(batches["train"] == [3, 4, 5])
assert(independent == [[3, 4]])

values[0] = [7]
assert(batches["train"] == [3, 4, 5])
```

The dictionary methods `values()` and `items()` take a **snapshot** under the usual value rules. They copy nested native collections and retain the identity of ordinary U objects. Reading a nested array into a separate variable ordinarily copies it too.

`deep_copy()` recursively copies U arrays, dictionaries, tuple and enum payloads, and ordinary U instances. It preserves repeated links and cycles through instances without rerunning constructors. A cycle made only of native collections raises an error. Explicit references, callables, iterators, modules and foreign handles retain identity. A copied bound method still targets its original receiver.

### Copy a batch containing Python objects

In a mixed batch, `deep_copy()` copies the U token IDs. The NumPy labels still share storage and the PyTorch tensor still participates in the original computation graph. This example runs on the CPU and requires NumPy and PyTorch.

```u scientific
use torch
use numpy as np

let features = torch.tensor([1.0, 2.0], requires_grad: true)
let labels = np.array([0, 1])
let batch = [([3, 4], features, labels)]
let copy = batch.deep_copy()
copy[0][0].push(9)
assert(batch[0][0] == [3, 4])
copy[0][2][1] = 7
assert(labels[1].item() == 7)
copy[0][1].sum().backward()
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
| Dict `keys` | `to_keys` returns the same immutable keys in a fresh array. |
| Dict `values`, `items` | Keep these for snapshots. Choose `as_values` or `as_items` for a view, `to_values` or `to_items` for a shallow copy. |
| `strip`, `lower`, `upper`, `replace` | `to_trimmed`, `to_lowercase`, `to_uppercase`, `to_replaced` |
| `splitlines`, `startswith`, `endswith` | `split_lines`, `starts_with`, `ends_with` |
| `isSome`, `isNone`, `isOk`, `isErr` | `is_some`, `is_none`, `is_ok`, `is_err` |
| `Result.mapErr`, `Result.andThen`, `Option.orElse` | `map_err`, `and_then`, `or_else` |
| `optionOr`, `resultOr` | `option_or`, `result_or` or the receiver’s `unwrap_or` |

Legacy `pop()`, `d.get(key)` and `d.remove(key)` use `()` for absence and return `any`. Switching to their `_option` forms requires handling `Some` and `None`. Leave Python objects and their methods alone when migrating U code.

Look up a contract with `ulang doc --std Result.map_err` or browse related functions with `ulang doc --std --open`. The [collection guide](collections.md) shows longer workflows.
