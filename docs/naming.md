# Naming U functions

Use `lowerCamelCase` for functions, methods, parameters, fields and local values. Use `PascalCase` for classes, interfaces, enums and variants. The primitive types `int`, `float`, `bool`, `str` and `any` keep their lowercase spellings.

A name should help a caller predict what changes, what comes back and what the result shares. Put the value a function operates on first so the caller can use `value.operation(args)`.

## Check spelling

```sh
ulang check --style
ulang check --style --short src
ulang check --style --json src/lib.u
```

`--style` adds naming diagnostics to the ordinary type check. It checks the selected U files and suggests a spelling at each declaration. For example, it suggests `batchSize` for `batch_size` and `ReadError` for an enum named `read_error`. Apply the rename to the declaration and its uses together. The checker leaves files unchanged.

The check covers functions, methods, parameters, fields, local bindings, classes, interfaces, enums and variants. Type names use `UpperCamelCase`, also called `PascalCase`. A host factory that receives the new class name can bind that class under its type name.

The checker also suggests current spellings for standard members. For example, `names.index(word)` becomes `names.indexOf(word)` when `names` is a U array. If the receiver is dynamic or belongs to an external library, the checker leaves its attributes alone.

The checker skips private names beginning with `_`, discarded values, host interfaces, C symbols and imports. Protocol methods such as `__getitem__` keep their external parameter names. Mark a compatibility declaration with `## @alias newName` to retain its old spelling and parameter labels during migration. Local bindings inside its body still get checked.

Use `--short` for clickable editor locations and `--json` for UTF-8 byte ranges. Naming errors make the command fail. Ordinary `ulang check` and `ulang run` continue to accept existing spellings.

## Choose a verb

| Intent | Convention | Examples |
| --- | --- | --- |
| Change a receiver or borrowed argument | Use a direct action. Name the affected part when needed. | `push`, `removeAt`, `clear`, `reverse`, `sort` |
| Expose existing data | Use a noun for a property or a short lookup name. | `len`, `indexOf`, `getOption` |
| Expose a writable view | Start with `as` and describe the source slots. | `asValues`, `asItems`, `asReversed` |
| Produce another representation | Start with `to`. A collection result has independent outer slots. | `toKeys`, `toItems`, `toTrimmed`, `toUppercase` |
| Copy the same representation | State the copy depth. | `shallowCopy`, `deepCopy` |
| Compute a result | Use the established operation name. | `abs`, `sum`, `min`, `join` |
| Answer a question | Use `is`, `has`, `can`, `should` or a predicate verb. Return `bool`. | `isEmpty`, `isOk`, `containsKey`, `startsWith` |
| Return a possibly absent value | Use `find` for a search or end with `Option`. | `findIndex`, `popOption`, `removeOption` |
| Supply a fallback | Use `Or` for a value, `OrElse` for a callback. | `getOr`, `unwrapOr`, `unwrapOrElse` |
| Change a result conditionally | Name the branch and preserve the other branch. | `mapErr`, `andThen`, `orElse` |
| Open, advance or consume a stream | Distinguish a lazy adapter from its consumer. | `iter`, `map`, `filter`, `next`, `collect` |

A name can convey the main action while the documentation explains other effects. `removeAt` shortens an array and returns its former element. `sum` computes a total and advances the cursor. Use [effect tags](documentation.md#describe-effects) to make those details searchable.

## Make the receiver clear

A dot call first looks for a member. A receiver-first function in scope also works as a chain step. It follows the same parameter contract as a direct call.

```u
fn padded(ids: [int], width: int) -> [int] {
    ids.extend([0] * (width - ids.len()))
    ids
}

fn addStop(ids: &[int], token: int) {
    ids.push(token)
}

let tokens = [3, 8]
let batch = tokens.padded(4)
assert(batch == [3, 8, 0, 0])
assert(tokens == [3, 8])

addStop(&tokens, 9)
assert(tokens == [3, 8, 9])
```

An ordinary U parameter receives a copy, including nested U data and ordinary class instances. Pass `&place` to opt into shared storage. A method operates on its bound receiver through `self`. A qualified method such as `Array::push` takes its receiver as an explicit argument, so use `Array::push(&tokens, 9)` to change the original. See [the call rules](runtime.md#copies-references-and-mutation).

## Know what stays shared

A **view** keeps the original slots in a fixed order. A **shallow copy** owns its outer slots and shares nested values. A **deep copy** also duplicates ordinary nested U data.

```u
let groups = {"train": [3, 4], "test": [8]}
let view = groups.asValues()
let rows = groups.toValues()
let detached = rows.deepCopy()

rows[0].push(5)
assert(groups["train"] == [3, 4, 5])
assert(detached[0] == [3, 4])

rows[0] = [7]
assert(groups["train"] == [3, 4, 5])

view[1] = [9]
assert(groups["test"] == [9])
assert(rows[1] == [8])
```

A view has fixed length. Appending an entry to the source leaves it outside the view. Removing a captured slot invalidates the view. Pass `&view` to let a function edit its slots. Binding `let snapshot = view` takes an ordinary value snapshot. See [collection views](runtime.md#collection-views).

`deepCopy()` preserves repeated links and cycles through U instances without running their constructors. Explicit references, bound methods, callables, iterators, modules and foreign handles keep their targets. An ordinary binding such as `let alias = job` also keeps the original instance. A U function receiving `job` by value gets a private copy.

### Copy a batch containing Python objects

The U token IDs below become independent. The NumPy labels still share storage, and the PyTorch tensor participates in the original computation graph. This example needs NumPy and CPU PyTorch.

```u scientific
use numpy as np
use torch

let features = torch.tensor([1.0, 2.0], requires_grad: true)
let labels = np.array([0, 1])
let batch = [([3, 4], features, labels)]
let copy = batch.deepCopy()

copy[0][0].push(9)
assert(batch[0][0] == [3, 4])
copy[0][2][1] = 7
assert(labels[1].item() == 7)
copy[0][1].sum().backward()
assert(features.grad.tolist() == [1.0, 1.0])
```

Use `labels.copy()` for separate NumPy storage. Use `features.clone()` to copy tensor storage while retaining gradient tracking, or `features.detach().clone()` to disconnect the copy from the original graph. Keep Python spellings such as `requires_grad` when calling Python APIs.

## Distinguish reading from inserting

`getOption` distinguishes an absent key from a stored `()`. `getOr` leaves a missing key absent. `getOrInsert` stores the fallback on a miss. The latter two evaluate and type-check their fallback even on a hit.

```u
let positions: Dict<str, [int]> = {}
assert(positions.getOr("blue", []) == [])
assert(!positions.containsKey("blue"))
positions.getOrInsert("blue", []).push(12)
assert(positions.getOption("blue") == Some([12]))
assert(positions.removeOption("blue") == Some([12]))
```

An immediate call on a stored bucket can change it. On a miss, `positions.getOr("blue", []).push(12)` would change a temporary array. Use `getOrInsert` when the change must persist.

## Separate a failed search from an invalid index

```u
let labels = ["red", "blue", "red"]
assert(labels.indexOf("red") == 0)
assert(labels.findIndex("green").isNone())
assert(labels.getOption(-1).unwrapOr("missing") == "red")

assert(labels.removeAtOption(9) == None)
assert(labels.removeAt(1) == "blue")
assert(labels.popOption() == Some("red"))
```

`indexOf` raises when the value is absent. `findIndex` returns `Option<int>`. `removeAt` requires a valid position, while `removeAtOption` leaves the array unchanged when the position is missing. Use `Result<T, E>` when the caller needs the reason for failure.

## Prefer the explicit names in new code

Earlier spellings of bundled functions remain searchable in `ulang doc --std`. The result points to the canonical declaration. Compatibility applies to specific standard APIs. Keep project-owned names and foreign attributes intact when migrating code.

Prefer `push` over `append` for one item. Use `getOption`, `removeOption` or `popOption` when `()` is a valid payload. Dictionary `values()` and `items()` take ordinary snapshots. Choose `asValues` or `asItems` for writable views, `toValues` or `toItems` for shallow copies.

Run `ulang doc --check` to catch conflicts between names, return types and effects. For example, `isReady` must return `bool`. Write [executable documentation](documentation.md#check-and-test-documentation) that asserts which values change.
