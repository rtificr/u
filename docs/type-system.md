# U type system

U checks known types before execution and supports dynamic values through `any`. A program can keep a host integration dynamic, supply a `.ui` file for selected signatures, or use ordinary typed U functions as adapters. The same rules apply to every host library.

The [grammar](grammar.md) covers spellings and precedence. Each `u` block below is a standalone program. Save a block as `main.u`, then run `ulang check main.u` and `ulang run main.u`. The examples using `datetime` and `math` require the Python bridge.

## Names, scopes and declarations

A declaration introduces a name in its lexical scope. A second declaration in the same scope is an error. A nested block can introduce its own local with the same spelling. Locals, classes, enums, imports and implementations stay within their declaring scope. A closure captures the bindings visible at its definition, including the identity of mutable bindings.

Declarations are checked in source order. A named function can refer to itself. Its body cannot rely on a later top-level declaration. Classes and enums collect their member signatures before checking method bodies, so methods can call one another.

`let` permits reassignment. `const` protects the binding itself. The elements of a constant array or dictionary and mutable fields of a constant instance can still be changed. A field declared `const` cannot be reassigned.

```u
let offset = 3
fn shift(value: int) -> int: offset + value

if true {
    let offset = "local"
    assert(offset == "local")
}
offset = 7
assert(shift(2) == 9)
```

A binding pattern unpacks an iterable into separate names. In `let (label, (x, y)) = sample`, each nested pattern must match the number of values at that level. The checker projects tuple slots and checks the length of a directly unpacked array literal. Other iterables are checked for the right number of elements when consumed. A `const` pattern makes every bound name constant. Inside a tuple pattern, `_` discards one value and may repeat. A standalone `_` remains an ordinary name.

A rest binding such as `...middle` collects the remaining items in input order. The required positions before and after it must all be present. For tuples and directly unpacked array literals, the checker preserves the types of those positions and joins just the captured item types. An exactly empty capture has type `[any]`. For an iterable with element type `T`, the rest has type `[T]` even if it happens to be empty at runtime. A string supplies one-scalar strings, and a dictionary supplies key-value pairs.

```u
let record = ("train", 4, 6, 8, true)
let name, ...samples, enabled = record
let values: [int] = samples
assert(name == "train" && enabled && values == [4, 6, 8])

let ..._, (first, ...inner, last) = (0, (1, 2, 3))
assert(first == 1 && inner == [2] && last == 3)
```

Rest patterns consume the complete input, including when the rest is discarded with `..._`. Use a finite source. A pattern without a rest checks for an excess item by pulling at most one value beyond the required positions.

A tuple pattern on its own reassigns existing mutable names. Each target must accept the corresponding value under the same type and callable rules as an ordinary assignment. Nested patterns, one rest per tuple and repeated discards work as in a declaration. Names must be distinct. A field, index or dereference requires its own assignment. The statement produces `()`.

```u
fn bounds() -> (int, int) {
    return 3, 8
}
let low, high = bounds()
low, high = high, low
assert(low == 8 && high == 3)

let middle: [int] = []
(low, ...middle, high) = range(5)
assert(low == 0 && middle == [1, 2, 3] && high == 4)
```

A comma can pack a tuple in a binding initializer, a `return` or an assignment. For example, `let point = x, y` binds one tuple. In `x, y = point` the existing names receive its two values.

A public declaration belongs at module scope. A U module begins with the prelude and its own bindings. Importers see only public values, types, exported enum constructors and public child modules. Importing a mutable binding directly gives access to the same storage. Reading a collection into a new variable still follows the copy rule below.

## Primitive types and numeric operators

| Type | Values and behavior |
| --- | --- |
| `int` | Signed 64-bit integer. Arithmetic, negation and updates check overflow. Integer `/` truncates toward zero. Division and remainder by zero fail. An integer exponent on an integer base must be nonnegative. |
| `float` | 64-bit floating point. A decimal or exponent literal must be finite. Converting a large integer to a float can lose precision. |
| `bool` | `true` or `false`. Ordinary U conditions require a boolean. A dynamic or foreign condition can use its runtime truth value. |
| `str` | Immutable UTF-8 text. Length, indexing and iteration use Unicode scalar values. Addition concatenates strings. |
| `()` | Unit, written as the empty tuple. It represents the result of a declaration, a loop, an omitted branch or a function with no result type. |
| `any` | Dynamic. A known signature, from U or a host interface, can explicitly use `any` for one or more positions. |

Mixed integer and floating-point arithmetic produces a float in either operand order. A concrete `float` annotation accepts and converts an integer. An `int` annotation rejects a float. Comparisons between integers and floats account for precision even when a large integer has no exact floating-point representation. C declarations require exact numeric types at the call boundary.

```u
fn half(value: float) -> float: value / 2
let converted: float = 3
assert(converted / 2 == 1.5)
assert(half(3) == 1.5)
assert(3 / 2 == 1)
assert(1 == 1.0)
assert(2 ** 3 ** 2 == 512)
```

For two integers, `/` truncates the quotient toward zero and `//` rounds it down. Both results have type `int`. If either operand is a float, `//` produces a float. Floor division by zero fails for both types. The remainder operator `%` keeps its existing truncating division rule.

Binary `&`, `|` and `^` accept two integers or two booleans and preserve that type. Both operands are evaluated. Unary `~` inverts all bits of an integer. Shift counts must be integers from 0 through 63. A left shift checks for signed overflow, and a right shift preserves the sign.

Floor division has the same precedence as multiplication. From tighter to looser, addition and subtraction come before shifts, then `&`, then `^`, then `|`, then comparisons. Prefix `&` still borrows a writable place.

```u
assert(-7 / 3 == -2)
assert(-7 // 3 == -3)
assert(-7 // 3.0 == -3.0)
assert(1 << 1 + 1 == 4)
assert(3 & 1 << 2 == 0)
assert(4 ^ 6 & 2 == 6)
assert(1 | 3 ^ 1 == 3)
assert(-3 >> 1 == -2)
assert(~0 == -1)
assert(true ^ false)

let flags = 1
let alias = &flags
flags |= 4
assert(*alias & 4 == 4)
```

The compound assignments `+=`, `-=`, `*=`, `/=`, `//=`, `%=`, `**=`, `@=`, `&=`, `|=`, `^=`, `<<=` and `>>=` use the corresponding binary operator. The left side must be writable and its type must accept the result. U evaluates the destination once and reads its current value before evaluating the right side. For example, `counts[nextIndex()] += 1` calls `nextIndex` once.

Built-in boolean `&&` and `||` evaluate their right operand only when needed. An overloaded `And` or `Or` method receives an evaluated right operand. Unary `-`, `!` and `~` dispatch through `Neg`, `Not` and `Invert` for user instances. Comparison implementations must return `bool`. For a foreign operand the host controls the operator and can return an object, including an array of comparison results.

When the right operand always exits, a native boolean on the left can still supply a result. For example, `flag && (raise "failed")` can return `false` when `flag` is a boolean, even if other possible values of `flag` have a different type. A literal `true && (raise "failed")` always raises. The checker still visits skipped operands for diagnostics, but a return inside a skipped operand of `false &&` or `true ||` contributes nothing to the enclosing lambda's result.

## Inference, dynamic values and exits

The checker infers the initial type of an unannotated binding. Explicit annotations describe the type exposed by the binding and give the runtime a concrete contract to check. Use an annotation where a dynamic result must obey a particular type. Unannotated storage and unresolved generic positions have fewer runtime guarantees.

The CLI passes inferred primitive, tuple and collection types to the interpreter. For example, after `let rate = 1.0` and `rate = 3`, the value of `rate / 2` is `1.5`. An embedding that runs a parsed program directly without checked expression types has less information. Use explicit annotations when that distinction matters.

```u
fn readValue(value: any) -> int: value
let raw: any = 42
let count: int = readValue(raw)
assert(count == 42)
```

Passing a string to `readValue` would be legal at the dynamic parameter and fail when the function returns its declared `int`. Concrete annotations on bindings, arguments, results and fields check dynamic values as they cross those boundaries. Collections and tuples are checked recursively. A value converted to a function type is checked on invocation. U nominal annotations identify the declaring class, enum or interface even when another module uses the same name. Host interfaces describe expected behavior. Their class names do not perform a host-language instance test.

A missing local name is an error. An unknown host import is dynamic. A call through `any` still checks every U argument expression and rejects duplicate labels and positional arguments following a label. A known non-callable value fails during checking.

The checker retains all reachable alternatives in branches and heterogeneous collections. A diagnostic or hover can display a union such as `int | str`. Union notation is internal and cannot be written as a source annotation. A concrete consumer must accept every known alternative. An incompatible element remains visible even when a later element is compatible or dynamic. Empty array and dictionary literals infer dynamic element or key/value types unless placed under a concrete annotation.

A block evaluates to its last reachable statement. The final separator does not discard an expression. A function declared with an omitted result or `-> ()` discards the normal tail expression in either body form. Explicit returns are checked against the result type. Lambdas infer their result from their own reachable returns and tail. Returning from a nested expression exits the current function or lambda. A path that has already returned contributes no value to its surrounding expression.

An `if` without `else` contributes unit on the false path. Both `while` and `for` yield unit, including when the body never executes. A non-unit function must account for the path where a loop performs zero iterations. Inside a loop body, `break` exits the nearest loop and `continue` skips to its next iteration. Each ends the current path. A nested function, lambda or comprehension cannot jump to an enclosing loop.

```u
fn firstPositive(values: [int]) -> Option<int> {
    for n in values {
        if n > 0 { return Some(n) }
    }
    None
}

let found = firstPositive([-3, 0, 9])
let answer = match found {
    Some(n): n
    None: 0
}
assert(answer == 9)
```

## Exceptions and cleanup

A `try` expression takes the value of its body or the first matching `except` handler. The checker joins these possible result types using the same rules as `if`. A `raise` expression exits its current path and contributes no value to the join.

```u
fn requirePositive(n: int) -> int {
    if n <= 0: raise "expected a positive count"
    n
}

let completed = 0
let count = try {
    requirePositive(-1)
} except as reason {
    assert(reason == "expected a positive count")
    0
} finally {
    completed += 1
}
assert((count, completed) == (0, 1))
```

A string raises a native U error. A host exception class or instance can also be raised. A selector such as `except builtins.ValueError` or `except (builtins.ValueError, builtins.TypeError)` requires a host exception class or a flat tuple of them. The checker rejects known non-class values and nested tuples. The host validates dynamic values and exception class membership at runtime.

A handler without a selector catches any remaining runtime error and comes last. Its optional `as` name is local to the handler and has type `any`. The value is the original host exception or a native U error message. An error raised by one handler propagates past the other handlers of the same `try`. A bare `raise` rethrows the active error inside a handler, including its nested blocks. A function, parameter default, field initializer or lazy generator cannot rethrow an enclosing handler's error.

A `finally` block runs on normal completion, failure, return and loop jumps. Its ordinary value is discarded. A new failure or control transfer from cleanup replaces the pending outcome. The checker still diagnoses invalid expressions and explicit return annotations in every block.

If evaluating an `except` selector always exits, its handler and later handlers cannot supply a result. The same rule excludes returns from a branch or loop body when evaluating its condition or input always exits.

## Functions and type parameters

Named functions declare each parameter type. Their result defaults to unit. A lambda can annotate all, some or none of its inputs. A zero-parameter lambda starts with `||`. Use a block for several statements.

```u
fn apply<T, U>(transform: fn(T) -> U, x: T) -> U: transform(x)
fn shift(bias: int) -> fn(int) -> int { |x| x + bias }

let midpoint: fn(float, float) -> float = |left, right| (left + right) / 2
print(apply(|x| x * 2, 21), shift(5)(7), midpoint(2, 3))
print(sorted(["cat", "a", "go"], key: |word| len(word)))
```

```text
42 12 2.5
[a, go, cat]
```

U infers an omitted parameter from an expected function type on a binding, assignment, return, default, typed collection element or direct callback argument. In `apply`, the second argument determines `T` before U checks the lambda body. A `key` lambda passed to `sorted`, `min` or `max` receives the item type. The body determines the result type, including reachable `return` expressions.

Without a unique callback contract, as in an untyped Python call or a positional argument after a spread of unknown length, an omitted input has type `any`. Write `|x: any|` to opt into dynamic checking explicitly or `|x: int|` to require integers. Lambdas have fixed arity.

U functions, methods and `impl fn` bodies share these parameter rules.

| Declaration | Binding rule |
| --- | --- |
| `x: T` | Accepts a positional value or its label unless a marker changes the rule. |
| `/` | Earlier parameters are positional-only. |
| `*` | Following fixed parameters require a keyword. |
| `*items: T` | Each remaining positional argument must fit `T`. The body receives `items: [T]`. Later fixed parameters require a keyword. |
| `**options: T` | Each unmatched keyword value must fit `T`. The body receives `options: Dict<str, T>`. This parameter comes last. |

Each omitted argument's default is evaluated at call time in the defining environment, with earlier parameters and the method receiver in scope. A provided argument skips its default. Positional defaults must be trailing. Required and optional keyword-only parameters can appear in either order. Variadic parameters have no default expression and receive an empty collection when no values match.

```u
fn summarize(first: int, /, *rest: int, scale: int = 1, title: str, **extra: int) -> (str, int) {
    let total = first
    for n in rest { total += n }
    for _, n in extra { total += n }
    (title, total * scale)
}

assert(summarize(1, 2, 3, title: "count", scale: 2, bonus: 4) == ("count", 20))
assert(summarize(7, title: "single") == ("single", 7))
```

Calls can expand an iterable with `...items` and a string-keyed mapping with `...:options`. Positional expansions precede named arguments and keyword expansions. A repeated argument label is an error. Tuple types, array literals and dictionaries with literal string keys allow the checker to identify individual arguments. For other expansions it checks the source and any known argument constraints. The runtime resolves the actual lengths and keys.

Each operand is evaluated once in source order. Expanding an iterable consumes it at that point. A U function then binds the resulting values to its declared parameters and checks their concrete annotations, just as for individual arguments. An erased generic parameter keeps the same limited runtime checking in both forms.

```u
fn score(base: int, bonus: int = base, scale: int = 1) -> int {
    (base + bonus) * scale
}

let input = (4,)
let settings = {"scale": 3}
assert(score(...input, ...:settings) == 24)
let twice: fn(int) -> int = score
assert(twice(5) == 10)
```

A type parameter must be declared in a surrounding generic header. Both `T` and `Item` are ordinary identifiers outside their respective declarations. A generic body must satisfy its contract for every possible type argument. For example, a function returning `Item` cannot unconditionally return `1`.

Calls infer fresh substitutions from their arguments, including nested generic types, tuples and callbacks. A polymorphic callback can be instantiated using the other arguments. An unconstrained type argument defaults to `any`. A generic class or enum name without arguments denotes its erased form, so its unresolved payloads are dynamic. Explicit applications must have the declared arity. `Array`, `Dict`, `dict` and `Iterator` annotations require their arguments.

```u
fn identity<Value>(value: Value) -> Value: value

fn apply<Input, Output>(f: fn(Input) -> Output, value: Input) -> Output {
    f(value)
}

let one: int = apply(identity, 1)
let word: str = apply(identity, "one")
let doubled: int = apply(|n: int| n * 2, one)
assert((one, word, doubled) == (1, "one", 2))
```

For a function assignment, the supplied function must accept everything the declared parameter types allow. Its result must fit the declared result type. These are contravariant parameters and a covariant result. In particular, a function requiring `int` cannot serve as `fn(float) -> int`.

### Storing functions

When U infers the type of a stored function, it keeps the parameter names, calling conventions and defaults. For example, a dictionary of image transforms can supply a callback to [`map`](collections.md#transform-and-filter-a-stream) for 8-bit pixels. The same function accepts a different peak for a 10-bit image.

```u
fn normalize(pixel: int, /, *, peak: float = 255.0) -> float: float(pixel) / peak

let transforms = {"pixels": normalize}
let pixels = transforms["pixels"]
assert(collect(map(pixels, [0, 255])) == [0.0, 1.0])
assert(pixels(1023, peak: 1023.0) == 1.0)

let fixed: fn(int) -> float = pixels
assert(fixed(255) == 1.0)
```

`pixels(1023, 1023.0)` fails checking because `peak` is keyword-only. Its default lets `map` call `pixels` with just the pixel value. A required `peak` would rule out that use and the assignment to `fixed`.

The explicit type `fn(int) -> float` exposes exactly one positional argument. Calling `fixed(1023, peak: 1023.0)` is an error. Use an explicit type like `[fn(int) -> float]` to give several functions with different parameter names a common positional interface.

If a lookup can yield several functions, the call must work for every known target. The checker also requires a replacement to preserve keyword labels, parameter kinds and default availability. A replacement supplied through `any` can still fail when called. With an explicit `fn(…)` annotation, U checks that a U function accepts the declared number of positional arguments when it enters the slot.

| Callable | Argument rules |
| --- | --- |
| Named U functions, methods, constructors with `init` and callable instances | Positional arguments first. Declared parameter kinds control which labels and additional values are accepted. |
| Lambdas with retained parameter names | Fixed positional or named arguments. |
| Values exposed through `fn(…)` annotations | Positional only. Anonymous parameter types provide no labels. |
| Tuple enum constructors | Positional only. |
| Field enum constructors | Every declared field by name, exactly once. |
| Intrinsics, linked core methods and C functions | C functions use positional arguments. Core functions and methods use positional arguments unless they declare options. These include `range` bounds, `enumerate` and `sum` with `start`, `map` and `zip` with `strict`, `print` with `sep`, `end` and `flush`, `str.split` with `sep` and `maxSplit`, `sorted` with `key` and `reverse`, and `min` and `max` with `key` and `default`. `assert` accepts a boolean and an optional string message. |
| Functions and methods in `.ui` files | The declared slots specify which arguments can be omitted, passed by position or passed by name. |
| Dynamic host calls | Positional arguments followed by distinct named arguments. The host checks its remaining signature rules. |

## Collections, copies and references

| Type | Reading, writing and iteration |
| --- | --- |
| `[T]` or `Array<T>` | An `int` index selects a writable element. Addition concatenates arrays. Iteration yields `T`. |
| `dict<K, V>` or `Dict<K, V>` | Keys are `int`, `bool` or `str`. Creation, lookup and writes check the declared key type. Iteration yields `(K, V)`. |
| `(A, B, …)` | Fixed length, with a distinct type per position. A literal index selects a specific type. A variable index can select any element type. Iteration can yield any element. |
| `str` | Indexing and iteration yield one-scalar strings. Strings and tuples have read-only native indexes. |
| `&T` | A writable reference to storage. The referent type is invariant. Use `*p` to read or assign explicitly. Member and subscript receivers dereference one level automatically. |

An `int` count on either side of `*` repeats a native array, string or tuple. Counts such as `true` and `2.0` are invalid. A nonpositive count produces an empty sequence of the same kind. For arrays and strings, `*=` assigns a new value of the same type. A saved array method keeps its original receiver. See [padding and repetition](collections.md#pad-and-repeat-sequences) for examples.

Adding two tuples joins their fields in order. The checker preserves each field type for concatenation and for repetition by a positive integer literal, within its type size limits. A variable, zero or negative repeat count gives the tuple result type `any`. Use a new binding when the result has a different number of fields. Compound assignment must preserve the shape of a fixed tuple.

```u
let sample = ("cat", 7)
let paired = 2 * sample + (true,)
let second: str = paired[2]
let active: bool = paired[4]
assert(second == "cat" && active)
let empty = sample * 0
assert(len(empty) == 0 && empty + sample == sample)
```

Immediate unpacking also preserves how to call a function. In `let first, second = (scale,) * 2`, both names retain the parameter labels, defaults and positional or keyword restrictions of `scale`.

Native repetition and tuple concatenation check the size of each result before copying. The limits are 1,000,000 copied values and 64 MiB of UTF-8 text per operation. Both limits include nested collection values and any method or constructor metadata copied with a callable. String dictionary keys contribute to the byte limit. The runtime counts references and bound array methods without traversing their shared storage.

An array, tuple or string index counts from zero at the start and from `-1` at the end. For example, `(1, "tail")[-1]` has type `str`. A negative index on the left of an array assignment follows the same rule. An index before the first element or past the last is an error. Negative integer dictionary keys retain their literal values.

Both `in` and `not in` return `bool`. A dictionary searches keys of the declared key type. Its iterator searches key-value pairs. A string searches for a substring, including the empty string. Arrays, tuples and other iterables compare each item to the search value with `item == value`. The checker allows mixed integer and float comparisons and accepts a search that can match one of the types in a heterogeneous collection. Every custom `Eq` implementation that may run must accept the search value. A reference to a container requires an explicit dereference. Python objects use the host's membership protocol.

Searching an iterator consumes items through the first match, or through exhaustion if there is no match. Negation changes only the result.

```u
let scores = {"train": 4, "test": 2}
assert("train" in scores)
assert("validation" not in scores)
assert(("test", 2) in iter(scores))
assert("🧪a" in "data🧪abc")
assert(3.0 in [1, 2, 3])

let steps = range(5)
assert(2 in steps)
assert(steps.next() == Some(3))
assert(9 not in steps)
assert(steps.next().isNone())
```

Binding an existing array, tuple or dictionary to another name copies its native contents and keeps the same class instances. A U parameter taking the collection by value also copies ordinary U class instances inside it. See [copy rules](runtime.md#copies-references-and-mutation) for repeated links, cycles and handles.

A reference from `&place` shares a variable, field or indexed slot. A literal or a constant binding cannot be borrowed as writable storage. A bound collection method keeps its original receiver if the source variable is rebound.

Array insertion or removal invalidates references to affected positions. Removing a dictionary key invalidates references to that slot, including after reinsertion. A later access through an invalidated reference reports a runtime error. Writes to unrelated positions preserve unaffected references.

```u
let values: [int] = [1, 2]
let separate = values
let shared = &values
separate.push(9)
shared.push(3)
let slot = &values[1]
*slot = 7
assert(values == [1, 7, 3])
assert(separate == [1, 2, 9])
```

`len` accepts arrays, dictionaries, tuples, strings and host values that support length. An empty tuple produced by repetition has length zero. The literal `()` denotes unit and has no length. A single native slice reads a copy with optional start, stop and step. The stop is exclusive. Bounds can be negative and a zero step is invalid. A tuple slice has type `any` because its resulting arity can depend on runtime bounds. Host subscripts pass through one key, a tuple key or a slice with its omitted bounds preserved.

`array.extend(items)` appends a finite iterable in order. Extension and plain slice assignment stage all converted values before modifying the destination. An iterator failure or rejected element leaves the staged prefix unapplied. Iterator advancement and independent side effects from callbacks remain visible. See the [collection guide](collections.md).

A plain assignment to an array slice consumes an iterable. For `[T]`, each replacement must fit `T`, and the expression produces a new `[T]` containing the converted replacements in input order. A resizable array permits insertion or deletion when the step is omitted or one. A [fixed-length view](runtime.md#collection-views) or any other step requires one replacement per selected position. Only individual native slots support borrowing with `&`, updates or compound assignment. Native strings and tuples remain read-only. Host objects retain their own slice assignment rules.

```u
let values: [float] = [1, 2, 3]
let alias = &values
let inserted: [float] = (alias[1:2] = range(4, 7))
assert(inserted == [4.0, 5.0, 6.0])
assert(values == [1.0, 4.0, 5.0, 6.0, 3.0])
values[::-2] = (9, 8, 7)
assert(values == [7.0, 4.0, 8.0, 6.0, 9.0])
values[1:4] = []
assert(values == [7.0, 9.0])
```

The two-argument form `d.get(key, fallback)` evaluates the key and fallback in order, even on a hit. It returns the stored value if present, including a stored unit. Otherwise it returns the fallback passed by value. For a known dictionary the checker joins the value and fallback types using the same rules as an `if` expression. Binding an array result to a name copies its native contents. Use `d[key].push(x)` to update a stored array in place. See [dictionary examples](collections.md#look-up-a-key-with-a-fallback).

The legacy operations `array.pop()`, `dict.get(key)` and `dict.remove(key)` return `()` on absence and have static type `any`. Use `popOption`, `getOption`, `removeAtOption` on arrays or `removeOption` on dictionaries to distinguish absence from a stored unit. `array.remove(index)` returns an element or raises a bounds error. `array.removeOption(index)` supports explicit absence handling.

```u
let seen: dict<str, ()> = {"present": ()}
assert(seen.getOption("present").isSome())
assert(seen.getOption("missing").isNone())

let counts: Dict<str, int> = {"one": 1, "two": 2}
let total = 0
for pair in counts {
    let n: int = pair[1]
    total = total + n
}
assert(total == 3)
```

## Classes, interfaces and operators

Calling a class constructs an instance. Field defaults run in declaration order in the defining environment, beginning with inherited fields. A default can read an earlier field through `self`. The initializer `init` can be inherited. Without an initializer the class takes no arguments. Instance fields and methods belong to instances. A method cannot use `self` or `super` as a parameter name.

An ordinary parameter of type `Counter` receives a copy of the instance. A parameter of type `&Counter` accepts a reference such as `&count` and can change the original. A binding such as `let alias = count` keeps the same object. Passing a bound method as a callback keeps that object as `self`.

```u
class Counter {
    let value: int = 0
    fn increment() { self.value += 1 }
}

fn nextValue(counter: Counter) -> int {
    counter.increment()
    counter.value
}
fn advance(counter: &Counter) {
    counter.increment()
}
fn invoke(action: fn() -> ()) {
    action()
}

let count = Counter()
let alias = count
assert(nextValue(count) == 1)
assert(count.value == 0)
advance(&count)
invoke(alias.increment)
assert(count.value == 2)
```

A method value such as `counter.advance` retains the receiver. The qualified form `Counter::advance` takes an explicit first argument instead. U passes that argument by value, so write `&counter` to update the original. Calling the method directly on `counter` also updates it.

```u
class Counter {
    let count = 0
    fn advance(by: int) -> int {
        self.count += by
        self.count
    }
}

let counter = Counter()
assert(Counter::advance(counter, 2) == 2)
assert(counter.count == 0)
assert(Counter::advance(&counter, 2) == 2)
assert(counter.advance(3) == 5)
assert(counter.count == 5)
```

`Base::method` selects the implementation declared on `Base`, including when its argument is a subclass. `Interface::method` selects the receiver's implementation of that interface. A qualified name can be stored, returned or passed to a higher-order function. [Method calls and qualified functions](grammar.md#method-calls-and-qualified-functions) covers lookup and chaining.

A subclass is assignable to its base class. Overrides preserve the method's parameter labels and kinds, keep optional parameters optional and satisfy the base function type. Fields cannot replace inherited members. The superclass position takes one class name. For a parameterized superclass the inherited arguments are erased.

An interface specifies full method signatures, including positional and keyword markers. In an interface, `= ...` promises a default. The implementation supplies the expression and must preserve that promise, the labels and the parameter kinds. Implementations appear in the lexical scope that declared the class. The class must provide the entire interface without extra methods or duplicate implementations. The checker can infer omitted interface arguments from the method signatures. An explicit target argument list repeats the target's declared type parameters. Specialized implementations for individual argument values are unsupported.

```u
interface Readable<Item> {
    fn read() -> Item
}

class Counter {
    let value: int = 0
    fn init(start: int) { self.value = start }
}

impl Readable<int> for Counter {
    fn read() -> int: self.value
}

impl Add<Counter, Counter> for Counter {
    fn add(other: Counter) -> Counter: Counter(self.value + other.value)
}

let c = Counter(2) + Counter(start: 3)
let reader: Readable<int> = c
assert(reader.read() == 5)
```

The [core interfaces](../stdlib/core/interfaces.u) declare the operator protocols. A class opts into each operator through an explicit `impl`. A field or unrelated method named `add` does not enable `+`. Operator implementations are inherited. For ordinary U values, arrays, tuples and dictionaries compare by contents. Enum equality compares owner, variant and payload. Classes use instance identity unless they implement `Eq`. Array membership uses the same equality rule.

| Operator | Required method for an overload |
| --- | --- |
| `+`, `-`, `*`, `/`, `//`, `%` | `Add.add`, `Sub.sub`, `Mul.mul`, `Div.div`, `FloorDiv.floorDiv`, `Rem.rem` |
| `&`, `\|`, `^` | `BitAnd.bitAnd`, `BitOr.bitOr`, `BitXor.bitXor` |
| `<<`, `>>` | `Shl.shl`, `Shr.shr` |
| `**`, `@` | `Pow.pow`, `MatMul.matMul` |
| `==`, `!=` | `Eq.eq` with a boolean result |
| `<`, `<=`, `>`, `>=` | `Ord.lt`, `Ord.le`, `Ord.gt`, `Ord.ge` with boolean results |
| Unary `-`, `!`, `~` | `Neg.neg`, `Not.not`, `Invert.invert` |
| `&&`, `\|\|` | `And.and`, `Or.or` |

Two strings support `<`, `<=`, `>` and `>=`. They compare Unicode scalar values from left to right, with a shorter prefix first. The same order applies to `sorted`. Comparing a string with a number using these operators is a type error.

```u
assert("" < "a" < "ab" < "β")
assert("a".le("a"))
assert(sorted(["β", "a", "ab"]) == ["a", "ab", "β"])
```

Calling an instance requires a callable implementation. A callable instance can satisfy a compatible function annotation.

```u
class Scale {
    let factor = 2
}
impl fn(value: int, /, *, extra: int = 0) -> int for Scale {
    self.factor * value + extra
}
let twice: fn(int) -> int = Scale()
assert(twice(6) == 12)
assert(Scale()(6, extra: 1) == 13)
```

## Enums and iteration

A variant belongs to its declaring enum. Constructors are available through the enum, such as `Option.Some(3)`, and as ordinary bindings where declared or imported. A constructor takes its payload by value, so `Some(job)` stores a copy of an ordinary U instance. Duplicate constructor names in one scope are errors. A discriminated enum requires distinct literal values of the declared primitive type. The `discriminator` property exists only on such enum values.

The checker validates the owner, tag, payload count and binding names in every pattern. It instantiates the payload types for the matched enum, including `Option<T>` and `Result<T, E>`. Every variant must be covered once unless a final `_` arm handles the remainder. A repeated payload binding name is an error except for ignored `_` positions.

An enum function is available on the enum object. An instance call binds the first parameter only when it is a fixed positional parameter whose declared type identifies that enum. Additional generic parameters can be inferred from callbacks.

```u
let maybe: Option<int> = Some(4)
let next = maybe.map(|n: int| n + 1)
assert(next.unwrapOr(0) == 5)

let outcome: Result<int, str> = Ok(7)
let code = match outcome {
    Result.Ok(n): n
    _: 0
}
assert(code == 7)
```

The lazy integer iterators `range(end)`, `range(start, end)` and `range(start, end, step)` exclude the end. The start defaults to zero and the step defaults to one. A negative step counts down and zero is invalid. The labels `start`, `end` and `step` are available. Both `range(6, step: 2)` and `range(end: 6, step: 2)` produce 0, 2 and 4.

`iter(items)` uses the same iteration protocol as a `for` loop. `enumerate(items)` yields pairs of an integer index and an element. Its optional second argument sets the initial index, as in `enumerate(items, start: 1)`. [`zip`](collections.md#combining-iterables-with-zip) infers one tuple field per input. For example, `zip([1], "x", [true], strict: true)` returns `Iterator<(int, str, bool)>`. With no inputs it returns an empty `Iterator<()>`. A positional spread of unknown length yields `Iterator<any>`. These iterators preserve the element types of known inputs, including dictionary key-value pairs. A collection iterator snapshots the collection. Leaving a loop early preserves the remaining iterator state. A custom class participates through `Iterator<T>` or `Iterable<T>`.

A U cursor's `next()` method returns `Option<T>`. The positional prelude function `next(cursor)` returns `T` directly and raises a native error on exhaustion. With a second argument, `next(cursor, fallback)` joins the item and fallback types as an `if` expression would. A plain iterable such as an array needs `iter(items)` first.

The [supplier form](collections.md#read-until-a-sentinel) `iter(read, stop)` requires a callable that accepts zero arguments. A supplier returning `T` produces an `Iterator<T>`. The sentinel can have a different type.

[`map` and `filter`](collections.md#transform-and-filter-a-stream) use positional arguments, with an optional keyword-only `strict` boolean on `map`. For one or more iterables, `map` passes their element types to the corresponding callback parameters. A callback returning `R` produces an `Iterator<R>`. The result of `filter` keeps the input element type. Its predicate takes one item and can return any value that supports `bool` conversion. The unit predicate `()` tests the item itself.

```u
let transform = map
let weighted: Iterator<float> = transform(|n, w| n * w, [1, 2, 3], [0.5, 0.0, 1.0], strict: true)
let positive: Iterator<float> = filter(|score| score > 0.0, weighted)
let first: float = next(positive)
assert(first == 0.5 && next(positive, 0.0) == 3.0)
assert(next(positive, 0.0) == 0.0)
```

For a class implementing both `Iterator<A>` and `Iterable<B>`, ordinary loops and `yield from` advance the iterator itself. The type checker requires values of `A` to fit `B`, including when an implementation is inherited. To request the separate iterable implementation, call `items.iter()` explicitly.

[`batched(items, n)`](collections.md#batching-a-stream) maps an iterable of `T` to `Iterator<[T]>`. Batch sizes may vary, so a batch is an array. For example, `batched(zip([1], "x"), 2)` has type `Iterator<[(int, str)]>`. The keyword-only boolean `strict` changes how a short final batch is handled and keeps the same result type.

An array comprehension evaluates its `for` clauses from left to right with a fresh scope for each item. A filter follows the usual condition rules and can use names from the current and preceding clauses. The element expression determines the array's item type. The result is an eager array, even with a lazy source.

```u
let labels = ["first", "second", "third"]
let values = [2, 0, 5]
let kept = [(i, label) for i, (label, n) in enumerate(zip(labels, values), start: 1) if n > 0]
assert(kept == [(1, "first"), (3, "third")])

let total = 0
for n in range(5, 0, -1) {
    if n == 4: continue
    if n == 2: break
    total += n
}
assert(total == 8)
```

```u
class Countdown {
    let remaining = 3
}
impl Iterator<int> for Countdown {
    fn next() -> Option<int> {
        if self.remaining == 0 { return None }
        let current = self.remaining--
        Some(current)
    }
}

let timer = Countdown()
let numbers: [int] = []
for number in timer { numbers.push(number) }
assert(numbers == [3, 2, 1])
assert(timer.next().isNone())
```

### Generator functions

Declare a lazy producer with `fn*`, a brace body and a result of `Iterator<T>`. The checker uses `T` at each `yield` site, including inside methods and nested generators. A comma separates fields of one tuple. A bare `yield` produces unit. A `yield from` statement forwards each item of an iterable and uses the same element type as a `for` loop.

```u
fn* indexed<T>(items: [T]) -> Iterator<(int, T)> {
    for i, item in enumerate(items) {
        yield i, item
    }
}

fn* labels() -> Iterator<(int, str)> {
    yield from indexed(["train", "test"])
    yield 2, "validation"
}

let rows: [(int, str)] = collect(labels())
assert(rows == [(0, "train"), (1, "test"), (2, "validation")])
```

Each suspension must be a statement. Branches and loops can suspend when used as statements. Expressions, comprehensions and the bodies of `try`, `except`, `finally` and `with` cannot suspend. A bare `return` ends iteration early. Returning a value is an error, and a trailing expression is evaluated and discarded.

A concrete result such as `Iterator<int>` checks dynamic values as the generator produces them. A type error at the yield site ends that generator. In a generic result such as `Iterator<T>`, the runtime erases `T` just as it does for ordinary functions. For dynamic inputs, bind the result to a concrete type such as `let rows: Iterator<int> = read(source)` to check each item on consumption. If this outer check rejects an item, it has already consumed that item. After catching the error, the caller can read the next one.

## Decorators

A direct decorator receives the declared value. A factory call first produces a decorator, even with zero arguments. Decorator expressions are evaluated from top to bottom and the resulting decorators are applied from bottom to top. The final value determines the binding type and must satisfy any explicit annotation on a binding.

```u
fn increase(n: int) -> int: n + 1
fn double(n: int) -> int: n * 2
fn configure() -> fn(int) -> int: double

@increase
@configure()
let answer: int = 20

assert(answer == 41)
```

## Host libraries and interfaces

A resolved U import has a closed public surface. The project checker checks dependencies and compares a paired `.ui` file with the source module. An interface can document a subset of the module, including inherited fields and methods. Every covered declaration must agree with its public counterpart, including type ownership, generic parameter names, parameter labels and mutability.

A foreign import without a static interface is dynamic. A wildcard such as `use vendor.*` without a `vendor.ui` supplies otherwise unknown names in that lexical scope. Existing bindings and prelude functions take precedence. A later declaration or explicit import takes precedence from that point onward. Saved values and closures created earlier retain the fallback they captured. An explicit module alias gives better typo detection.

Wildcard imports from U modules and declared host interfaces introduce ordinary bindings. The wildcard imports the public exports of a `.u` module or the names declared in a `.ui` interface. A known host interface supplies types for declared values, fields, functions and methods. A host class can still use runtime protocols for indexing, slicing, iteration, length, truth testing, calls and operators. Use a qualified type such as `host.Batch<int>` if multiple imported interfaces declare `Batch`.

An explicit foreign import without a `.ui` file can also name a type. For example, `use numpy as np` permits `np.ndarray`, and `use torch.Tensor as T` permits `T`. Grouped imports work the same way. The checker keeps the full import path, so aliases of the same class share one label. Only explicit bindings introduce these paths. An ordinary variable of type `any` or an untyped foreign wildcard cannot introduce a type, and a nearer local declaration shadows the import.

```u
use datetime as dt
use datetime.{date as Day}

fn firstOfMonth(day: Day) -> dt.date: day.replace(day: 1)

let first = firstOfMonth(dt.date(2025, 2, 14))
assert(first.day == 1)
```

The checker treats such a type as an opaque host object. Its members, calls and operators stay dynamic. The checker cannot verify a spelling inside a dynamic module or determine whether two paths name aliases or related classes. It allows one opaque host type where another is expected. When the Python bridge resolves an explicitly imported class, the runtime checks the actual object against that class or a subclass. A declared `.ui` interface keeps its own static member and signature checks. Use an interface to declare generic parameters or catch member typos before execution.

Use U types such as `int`, `bool`, `str` and `[int]` for native values. Passing a known native value directly to an opaque host annotation is a static error. An explicit `any` boundary defers the decision to the runtime when the Python class of the converted value matters.

A `with manager as value { ... }` block requires a foreign context manager. The optional `as` pattern binds the dynamic entry result only in the block. The manager exits after the body, including on an early return or loop jump. Normal completion produces unit.

After entry, a manager can suppress an error from unpacking the binding or running the body. In that case execution continues after `with`. An outer manager can also suppress an error from entering an inner manager. The checker includes this path even for a manager that you know will propagate errors. Give a non-unit function a fallback when evaluating a return value could fail.

```u
use builtins
use contextlib

fn parseCount(text: str) -> int {
    with contextlib.suppress(builtins.ValueError) {
        return builtins.int(text)
    }
    0
}

assert(parseCount("12") == 12)
assert(parseCount("unknown") == 0)
```

The manager cannot suppress a `return`, `break` or `continue` itself. A simple transfer such as `with manager { return 7 }` needs no fallback. The checker treats calls, indexing, checked arithmetic and other computations it cannot prove safe as possible sources of errors.

In a host class declaration, `fn init(...)` describes construction. If the host supports explicit initialization, `HostClass.__init__(instance, ...)` uses the same parameter rules with an additional positional receiver. The bound form `instance.__init__(...)` supplies that receiver automatically. This allows a Python subclass implemented with U callbacks to invoke its base initializer. An omitted initializer leaves the remaining arguments dynamic. Ordinary U classes have no implicit `__init__` alias.

For the [example adapter interface](grammar.md#modules-native-declarations-and-interface-files), `transform(2, label: "ok")` leaves both `offset` and `scale` to the host. `transform(2, 3, scale: 0.5, label: "ok")` fills all four slots. Naming `x`, passing `scale` positionally or omitting `label` is an error. The checker binds each argument to its declared slot before inferring type arguments. Omitted defaults provide no type evidence.

In a variadic host signature, each argument is checked individually. For the example adapter, `aggregate(2, 3, title: "loss", factor: 0.5)` checks both positional values and the extra keyword as floats. The declared `title` parameter requires a string even when `**weights` is present. Both variadic groups can be empty. Only supplied arguments contribute to generic inference. `fn invoke(*args: any, **kwargs: any) -> any` allows arbitrary argument values while preserving checks inside the expressions that produce them.

For an expanded call with a known `.ui` signature, the interpreter checks the actual positional values and keyword entries against the declared parameters before entering the host function. This includes arguments written after a spread. For example, `aggregate(...values, 3, ...:options)` converts the positional integers to floats, checks `title` as a string and checks each extra weight as a float. A missing required parameter, an extra argument without a matching slot or an incompatible concrete value stops the call. Producing an argument or consuming an iterator may already have had side effects.

A callback supplied dynamically must be callable. For a declared U function, method, class or callable instance the runtime also checks that its signature accepts the required number of positional arguments. This check runs when the value crosses the typed boundary, including a generator yield. It does not evaluate default expressions. Dynamic host functions bind their own arguments when called. The wrapper checks the arguments the host passes to the callback and the value it returns when the callback runs. The outer call cannot predict that result. A call through `any` has no declared parameter types to enforce.

A named argument first binds a matching ordinary or keyword-only parameter. If it has already been supplied positionally, the call is rejected. Otherwise, an unmatched label goes to the variadic keyword parameter if present. Positional-only and variadic parameter names can themselves occur as extra keys. For `fn tag(x: int, /, **labels: str)`, the call `tag(1, x: "left")` supplies an integer and an independent string label. Calling `tag(x: "left")` leaves the positional parameter missing.

A U or host function can satisfy a positional callback if it accepts the callback's arity positionally and every omitted fixed slot has a default. For example, `fn inc(x: int, /, *, amount: int = ...) -> int` can be used as `fn(int) -> int`. A required keyword-only parameter prevents this conversion. A variadic positional type repeats for each additional callback argument. A paired U source declaration and `.ui` signature still require matching parameter kinds and defaults.

```u
use math
fn distance(x: float, y: float) -> float {
    math.sqrt(x * x + y * y)
}
assert(distance(3, 4) == 5.0)
```

Checking never imports Python or loads a native library. A host implementation can disagree with its interface at runtime. Concrete U annotations provide useful checks at the boundary. Explicit C calls additionally require the supported [numeric ABI](grammar.md#modules-native-declarations-and-interface-files). A C `float` argument requires a floating-point value such as `4.0`, even when supplied through `any` or a spread.

## Current limits

Recursive type compatibility and inferred type depth have a limit of 64 levels. The checker bounds one inferred type or generic expansion to 8,192 type nodes. These limits also apply when many short declarations build a large type indirectly. For editor recovery the checker collects up to 64 errors per source. A recovered or partially checked program is unsuitable for execution.
