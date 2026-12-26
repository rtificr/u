# U runtime semantics

Each U block below is a complete script. Save a block as `example.u`, then run
`ulang check example.u` and `ulang run example.u`. The examples use the
[bundled core library](../stdlib/core/README.md).

## Evaluation and scope

U evaluates operands and arguments from left to right. Positional values
and `...items` precede named values and `...: options`. A positional spread
pulls an iterable. A keyword spread reads string keys from a dictionary or a
host mapping. Each expression runs once. Repeated labels are errors even
when they come from different mappings. Expansion stops with an error if the
argument list would grow past one million entries during a spread.

U takes each value argument as soon as its expression finishes. If a later
argument changes the original object, the earlier copy keeps the old data.
Passing the same object twice creates two separate copies. A reference
continues to see changes made after the call starts. These rules also apply
to values pulled from a spread and to generator arguments.

A chain such as `0 <= index() < width` evaluates `index()` once. Each
comparison uses the two adjacent operands. If a comparison fails, its result
becomes the result of the chain and later operands stay unevaluated. The
last comparison keeps its own result, including a Python array or tensor.
In a direct `if` or `while` condition an intermediate Python object is
truth-tested only once. Use `(x >= 0) & (x < width)` for an elementwise
mask when `x` is a tensor. A comparison chain needs a single truth value
at each intermediate step.

```u
let events: [int] = []
fn read(n: int) -> int { events.push(n); n }
let labels = ["green", "red", "blue"]
let i = 1
assert(0 <= read(i) < len(labels))
assert(!(4 < read(i) < read(99)))
assert(events == [1, 1])
assert(0 <= i < len(labels) && labels[i] in ["red", "blue"])
```

An ordinary parameter can receive one positional or named value. A slash
makes earlier parameters positional-only. A bare star or a variadic
positional parameter makes later parameters keyword-only. `*items: T`
collects excess positional values into a fresh `[T]`. `**options: T`
collects unmatched keywords into a fresh `Dict<str, T>`, including keys
that happen to spell a positional-only parameter name. Empty collections
are valid and retain their element contracts. A default expression runs
only when needed, in declaration order, with access to the defining scope,
the method receiver and earlier arguments. Mutating a default collection
from a literal never changes a later call's default.

Anonymous function types and tuple variants take positional arguments.
Field variants require every field by name. Foreign backends receive ordered
positional and named arguments. See the [parameter grammar](grammar.md)
and [call checking rules](type-system.md).

```u
let log = []
fn mark(n: int) -> int { log.push(n); n }
fn offset(n: int, /, *extra: int, bias: int = mark(n)) -> int {
    sum(extra, start: n) + bias
}
assert(offset(4, 2) == 10)
assert(offset(4, ...[1, 2], bias: 0) == 7)
assert(log == [4])
```

A block evaluates to its last statement. An empty block, a declaration, a
`while` loop and a `for` loop yield `()`. A false `if` without an `else`
also yields `()`. A function without an explicit result type has result `()`
and discards its body value. A lambda infers its result. A `return` inside
an expression exits the innermost function or lambda. A top-level `return`
is an error.

A closure captures the bindings visible at its declaration. Mutating a
captured binding changes what later calls observe. A nested declaration can
shadow a binding. Declaring the same name twice in one scope is an error.
Functions can call themselves. General forward references are unavailable.

```u
fn counter(start: int) -> fn() -> int {
    let n = start
    || { n++ }
}

let next = counter(40)
assert(next() == 40)
assert(next() == 41)
```

Class defaults run once per instance, in the class's defining scope.
Base fields initialize before derived fields. A default may use `self` and
earlier fields. The selected `init` method runs after all defaults, including
when inherited. `super.method()` starts lookup at the defining method's parent.
A callable instance requires `impl fn`.

Decorators apply to bindings, functions, classes and enums. U evaluates
decorator expressions and factory arguments from top to bottom, then applies
the resulting callables from bottom to top. `@wrap` supplies a callable
directly. `@wrap()` first calls a zero-argument factory. `@lang` is reserved
for exact, source-declared intrinsic links.

## Control flow and cleanup

A nested `if` may follow `else` directly. `break` exits the innermost loop.
`continue` starts its next iteration. Neither transfer crosses a function
boundary or a comprehension. A failed unpack or another runtime error can
be handled by an enclosing `try`.

A successful `try` evaluates to its body's value. On failure, selectors run
in order until one matches. A Python exception class matches its subclasses
and a tuple selects any of its classes. An unqualified `except` handles
any runtime failure, including Python process exits. Use a narrower class
to let interrupts and exits propagate. A U runtime failure binds its message
as a string. A Python failure binds its original exception object. The
optional `as` name is local to that handler.

`raise message` signals a native error when given a string. Python exception
instances and classes are also accepted. A bare `raise` in a handler
propagates the original failure, including its location. A new failure in a
selector or handler goes to the enclosing region. The selected handler's
value becomes the result. A `finally` body always runs, including during a
return, loop transfer or rethrow. Its normal value is discarded. A control
transfer or failure from `finally` overrides the previous outcome. Static
checking of every branch still happens before execution.

```u
let exits = []
fn firstEven(xs: [int]) -> int {
    try {
        for x in xs {
            if x % 2 != 0: continue
            return x
        }
        raise "no even number"
    } except as message {
        assert(message == "no even number")
        -1
    } finally { exits.push(xs.len()) }
}
assert(firstEven([3, 6, 8]) == 6)
assert(firstEven([1]) == -1)
assert(exits == [3, 1])
```

`with manager as binding { ... }` enters a foreign context manager and
binds its entry value in a child scope. The binding is optional. After
successful entry the runtime calls exit exactly once, even if unpacking
fails. Normal completion, `return`, `break` and `continue` exit without an
error. A truthy exit result can suppress a failure. The `with` expression
itself yields unit. Nested managers exit from the inside out. See the
[Python guide](../stdlib/python/README.md) for host examples.

## Copies, references and mutation

An ordinary U function parameter receives its own copy of the argument’s
data. Use `&place` to let a function edit the caller’s storage. A method
operates on its receiver through `self`.

With `Type::method` the receiver becomes an explicit argument. Pass a
reference to change the original. Storing the method in a variable keeps
that rule. A [free function in a method chain](grammar.md#method-calls-and-qualified-functions)
also takes its receiver as an ordinary argument.

```u
let queue = ["load", "train"]
let take = Array::popOption
assert(take(queue) == Some("train"))
assert(queue.len() == 2)
assert(take(&queue) == Some("train"))
assert(queue == ["load"])
queue.push("save")
assert(queue == ["load", "save"])
```

| Value | Binding an existing value with `let` | Passing a value to a U parameter |
| --- | --- | --- |
| Scalars, strings and unit | Copies the value | Copies the value |
| Arrays, dictionaries, tuples and enum payloads | Copies native contents and keeps existing class instances | Copies native contents and ordinary U instances inside them |
| Ordinary U class instance | Names the same object | Copies the instance and its data |
| Explicit reference | Refers to the same storage | Refers to the same storage |
| Iterators, callable instances, functions, modules, Python objects and other resource handles | Keeps the same object | Keeps the same object |
| Bound method | Keeps its original receiver | Keeps its original receiver |

Python can pass a live wrapper back to a U callback. The callback sees
the original U instance. If it calls another U function, the usual
argument rules apply again. Pass `&value` to share that instance.

Within one argument, repeated links to an instance point to a single copy.
Cycles through instances remain intact. Copying skips field initializers
and constructors. Here both channels use the same track, and the track
links back to itself. The preview edits a copy of that track.

```u
class Track {
    let events: [str] = []
    let link: any = ()
    fn add(name: str) { self.events.push(name) }
}

fn preview(tracks: [Track]) -> Track {
    tracks[0].add("beat")
    assert(tracks[0] == tracks[1])
    assert(tracks[1].link == tracks[0])
    tracks[1]
}

let track = Track()
track.link = track
let channels = [track, track]
let draft = preview(channels)
assert(draft.events == ["beat"])
assert(draft != track && track.events.isEmpty())
```

### Collection copies and references

An array literal such as `[job]` keeps the original instance.
Methods that store inputs, such as `push`, `extend` and `update`, take
arguments by value. So do dictionary defaults and enum constructors.
For example, `queue.push(job)` and `Some(job)` each store a copy of an
ordinary U instance. See [storing class instances](collections.md#store-class-instances).

Queries such as `contains`, `indexOf` and `findIndex` compare the
original objects. Snapshots, iteration and selection with `min` or `max`
keep the identity of existing class elements. A [U callback](collections.md#transform-and-filter-a-stream)
receiving an item by value gets its own copy.

An `as` collection method returns a view of existing slots. A `to`
collection method or `shallowCopy()` creates new outer slots and shares
nested values. Use `deepCopy()` to copy nested collections and ordinary U
instances recursively. See [what stays shared](naming.md#know-what-stays-shared)
for the limits on copying objects and foreign handles.

An unshared array of exact primitive values can cross a typed boundary without a second allocation. U still checks every element and enforces the resulting storage type on later writes. An observed or shared array keeps its original storage contract. Conversions, nested containers and reference checks use the usual element checks and preserve the failing index.

A `const` binding cannot be reassigned or directly borrowed. An array or
instance held there can still be mutated. A member or index receiver is
evaluated once. For a single target, U resolves its location before
evaluating the right-hand side. A compound update such as `rows[index()] += delta`
resolves the address and reads its old value once before evaluating `delta`.
It applies ordinary addition and writes the result back. For Python values
this uses the usual binary operator, without forcing an in-place mutation
that could disturb autograd. A read through `*reference` copies the value, and a
write through it changes the referenced storage. Member and index lookup
automatically dereference one level. A method can operate on a temporary, including an array literal.

An array element reference becomes invalid if its element is removed or
an edit shifts its index. Appending at the end leaves earlier references
valid. A reference to a dictionary entry becomes invalid when its key is
removed. Reinsertion does not revive it. A reference to a binding follows
assignment to that binding. A reference to a contained element retains its
original container.

```u
fn record(log: &[int], value: int) {
    log.push(value)
}
fn preview(log: [int], value: int) -> [int] {
    record(&log, value)
    log
}

let numbers = [1, 2]
let duplicate = preview(numbers, 9)
assert(numbers == [1, 2])
record(&numbers, 3)
assert(numbers == [1, 2, 3])
assert(duplicate == [1, 2, 9])

let append = numbers.push
let size = numbers.len
numbers = [4]
append(5)
assert(size() == 4)
assert(numbers == [4])
```

### Collection views

A view has a fixed length. The view and its source read and write the
same slots. A plain `let copy = view` copies the current values using the
binding rules above. Pass `&view` to let a function edit the original slots.

```u
fn setFirst(values: &[int], n: int) {
    values[0] = n
}
let counts = {"red": 2, "blue": 4}
let view = counts.asValues()
let copy = view
setFirst(&view, 7)
assert(counts["red"] == 7)
counts["blue"] = 6
assert(view == [7, 6])
assert(copy == [2, 4])

view.reverse()
assert(counts["red"] == 7 && counts["blue"] == 6)
view[:] = [9, 10]
assert(counts["blue"] == 9 && counts["red"] == 10)
```

- An index write or an equal-length slice assignment replaces values.
  Operations that resize the view raise an error. In `d.asItems()`, each
  replacement pair must keep the key of the entry it replaces.
- Reordering a view changes only how its indexes map to source slots.
  Later writes still reach those slots.
- Appending to the original array or inserting new dictionary keys leaves
  the view at its original length. Removing a captured entry or shifting
  its position in the original array invalidates the view just as it
  invalidates a direct element reference.

## Numeric values and operators

`int` is a signed 64-bit integer. Arithmetic, unary negation, integer power
and postfix updates check overflow in every build. Integer division with `/` truncates
toward zero. The sign of `%` follows the dividend. Division and remainder reject zero and the overflowing minimum
integer divided by `-1`. A failed update leaves storage unchanged. A successful
postfix update yields the old value. An integer exponent must be nonnegative
when the base is also an integer.

`float` uses binary64 arithmetic. A mixed arithmetic expression widens the
integer operand. Assigning or passing an integer to a float slot also widens
it. Mixed numeric comparisons preserve integer ordering even beyond the
exact integer range of a float.

Floor division (`//`) rounds down. Two integers yield an integer. With a
float operand the result is a float. Both forms reject division by zero.
For integers, the minimum value floor-divided by `-1` overflows. Use
`a - (a // b) * b` if you need a remainder with the sign of the divisor
and the intermediate product fits.

Both operands of `&`, `|` and `^` are evaluated. The native forms accept
pairs of integers or pairs of booleans. The prefix `~` complements all
64 bits of a signed integer. Native shifts require a count from 0 through
63. A left shift checks signed overflow and a right shift extends the sign.
For Python arrays and tensors these operators use the host's elementwise
operations. Parenthesize each comparison when combining masks, for example
`(logits > 0) & (logits < 5)`.

```u
assert(-7 / 2 == -3 && -7 // 2 == -4 && -7 % 2 == -1)
let active = 1 << 5
active |= 1 << 2
assert(active & 4 != 0)
active &= ~(1 << 5)
assert(active == 4)
assert(-3 >> 1 == -2)
```

Only a built-in `false && rhs` or `true || rhs` skips its right operand.
User operators require their declared interface implementation and evaluate
both operands. `Eq` and `Ord` implementations must return booleans. `**` is
power. `@` invokes `MatMul.matMul` or the foreign backend's matrix operation.

```u
let amount: float = 3
assert(amount / 2 == 1.5)
assert(2 ** 3 ** 2 == 512)
assert(9007199254740993 > 9007199254740992.0)
assert(true || (1 / 0 == 0))
```

Equality compares strings exactly, arrays and tuples element by element,
and dictionaries by key and value independently of insertion order. Enum
equality includes the defining enum, variant and payload. Instances use
identity unless they implement `Eq`. `contains` uses the same equality
operation. U delegates foreign arithmetic, reflected operations, comparisons,
truth tests, indexing and iteration to the connected backend. Rich comparison
results may themselves be foreign values. A backend can reject a truth test
on a value without a single truth value.

## Types at runtime

The CLI checks the reachable project before execution and passes inferred
expression types to the interpreter. Explicit annotations on variables,
fields, parameters, results and variant payloads validate values crossing
from `any`. Arrays, dictionaries, tuples and enum payloads are checked
recursively. Typed collection writes validate keys and elements. A declared
function type checks arguments and results when the callable is invoked.

A concrete annotation on a generic class checks its fields after
initialization and carries those type arguments to later methods and writes.
Aliases to the instance share that specialization. Class and enum identities
come from the declaring scope, so equally named types in separate modules
remain distinct. An explicit `any` stays dynamic. Empty unannotated
collections start with dynamic element types. A mixed collection can retain
multiple alternatives.

A narrowed reference validates reads and writes through that reference.
If another alias replaces a dynamic binding with an incompatible value, the
next typed read reports the mismatch. For a shared array or dictionary, the
element contract applies to writes to the original allocation. Borrowing
a typed collection through `any` preserves that contract.

```u
fn replaceFirst(items: &[any], value: any) {
    items[0] = value
}
let samples: [int] = [10, 20]
let recent = samples.asReversed()
replaceFirst(&recent, 30)
let rejected = try {
    replaceFirst(&recent, "bad")
    false
} except as error {
    error.contains("expected int")
}
assert(rejected && samples == [10, 30])
```

An annotation can also request a value conversion. For example, binding
an untyped nested array to `[[int]]` can allocate checked rows, even if
the expression produced a shallow copy. Converting `[int]` to `[float]`
creates a separate array. Borrowing `[int]` as `&[float]` would make a
write ambiguous, so U rejects it.

A typed iterator validates each element when pulled and shares the underlying
cursor with other handles. Passing it through `iter` or `Iterator<any>`
preserves the same cursor and its existing checks. If an element fails a
check, that item has been consumed. The next pull resumes with the next
item.

A `.ui` signature gives the checker a view of a foreign module. At a checked
foreign call, known argument types and concrete built-in results are checked
at the boundary. Calls with expansions match the values actually emitted
against the instantiated signature before invoking the host. A checked C
call requires its exact declared numeric types. A Python scalar subclass
keeps its identity under `any`, while an explicit compatible primitive
annotation reads its built-in payload. An arbitrary conversion method is
insufficient. For variadic parameters, U checks each supplied argument
against its element type. The backend receives the actual arguments and
supplies its own defaults. A result declared as a function must be callable,
and its arguments and result are checked when invoked.

Foreign nominal types still depend on the backend for identity and behavior.
A `.ui` file cannot verify the internals of an opaque object. Unbound
generic parameters, erased foreign data and dynamically discovered members
can still require concrete annotations at the point of use.

```u
let dynamic: any = 3
let converted: float = dynamic
let values: [float] = [converted]
values.push(5)
assert(values[1] / 2 == 2.5)
```

## Collections and iteration

Native arrays, tuples and strings use zero-based integers. Negative
indexes count from the end. `-1` selects the final element. An out-of-range
single index raises an error.
Only array and dictionary subscripts are writable among the native
collections. Dictionary keys are integers, booleans or strings. A missing
key on direct lookup is an error. Adding two arrays concatenates copies
of their elements. String indexes and lengths count Unicode
scalar values. A combining mark occupies its own position.

Use `sequence[start:stop:step]` to read a slice by value. Bounds are optional
and clamp to the ends. Negative slice bounds count back from the end, and
a negative step walks backward. A zero step is an error. Comma-separated
indexes become a tuple, which a foreign backend can interpret together with
slice components. An ellipsis in a host subscript, such as `batch[..., -1]`,
passes the host singleton. A U unit in that subscript becomes Python `None`.
Native sequences take a single integer index or slice.

```u
let labels = ["a", "b", "c"]
assert(labels[::-1] == ["c", "b", "a"])
assert(labels[1:3] == ["b", "c"])
assert("🍏a"[0] == "🍏")
let items: Dict<str, ()> = {"ok": ()}
assert(items.getOption("ok").isSome())
assert(items.getOption("missing").isNone())
```

A plain assignment to a native array slice takes any iterable. The target
and bounds are evaluated once, before the source. The result is an array
of the elements written, after type conversion. A unit step permits insertion
and deletion on resizable arrays. For a [view](#collection-views) or any
other step, including `-1`, the number of elements must match exactly.
The runtime reads at most one extra item to detect an excess.

U stages the items before writing. A failed conversion, a mismatched count
or a structural edit that invalidates the target leaves the staged write
unapplied. Side effects of evaluating the source still take effect. Replacing
slots in place preserves element references. A resize invalidates references
from the first edited position onward. A native slice itself cannot be
borrowed or compound-assigned. String and tuple slices remain read-only.

```u
let samples = [10, 20, 30, 40]
samples[1:3] = range(1, 4)
assert(samples == [10, 1, 2, 3, 40])
samples[::-2] = [4, 5, 6]
assert(samples == [6, 1, 5, 3, 4])
samples[1:4] = []
assert(samples == [6, 4])
```

For a membership test, `key in dictionary` queries keys and `part in text`
looks for a substring. Arrays, tuples and streams compare items in order
until the first match. A stream resumes immediately after that item.
`not in` negates the same scalar test without repeating it. Python
objects retain their own membership protocol.

`range(end)` starts at zero. `range(start, end, step)` accepts a nonzero
signed step, defaulting to one. Both forms are lazy, exclude `end` and stop
without wrapping when the last step exceeds the signed integer range. Arrays and dictionaries
iterate over snapshots taken when iteration starts. Dictionaries yield
`(key, value)` pairs in insertion order. Strings yield single-scalar strings.
A native iterator's `next()` returns a real `Option`. A user iterator
implements `Iterator<T>` and supplies `next() -> Option<T>`. An iterable
implements `Iterable<T>` and supplies `iter() -> Iterator<T>`. A `for` loop
pulls one element at a time. Returning early preserves the remaining cursor.

```u
fn first(items: Iterator<int>) -> int {
    for item in items { return item }
    0
}

let items = range(1, 9223372036854775807)
assert(first(items) == 1)
assert(items.next() == Some(2))
```

`iter(items)` exposes a cursor with `next()`. `enumerate(items, start: n)`
numbers values beginning at `n`, zero by default.
[`batched(items, n)`](collections.md#batching-a-stream) pulls up to `n`
items per array. With `strict: true`, a short final batch raises an error
when requested and closes the adapter.
[`zip`](collections.md#combining-iterables-with-zip) pulls one value from
each input in order and stops at the shortest input. Earlier inputs can
lose one item on that final pull. With `strict: true`, unequal lengths
raise an error when discovered. Advancing the same active cursor
recursively raises an error.

After a native cursor returns `None`, further pulls return `None` without
reading the source. This also applies to the cursor that `iter(source)`
provides for a custom iterator. Calling `source.next()` directly still runs
the class's own method.

Fixed-width tuple patterns require the exact number of values and read at
most one extra item at each level. To accept a variable number of values,
place one `...name` anywhere in a tuple pattern. It collects the remaining
values into an array, possibly empty. Use `..._` to discard those values
or `_` to skip a single position. A standalone `_` remains a normal name.

```u
let shape = [32, 64, 48, 3]
let (batch, ...spatial, channels) = shape
assert(batch == 32 && spatial == [64, 48] && channels == 3)
let (...ticks,) = range(3)
let (first, ..._, last) = range(8)
assert(ticks == [0, 1, 2] && first == 0 && last == 7)
let ((id, ...flags), ...scores) = ((7, 1, 0), 0.25, 0.75)
assert(id == 7 && flags == [1, 0] && scores == [0.25, 0.75])
```

Rest patterns require a finite input. They exhaust each outer input before
unpacking its nested patterns. A named rest can collect up to one million
items from a cursor, excluding the fixed positions. The first excess item
is consumed and raises an error. This limit does not apply to native arrays
or tuples. A discarded rest drains the cursor without storing the middle
items and still propagates iterator errors.

Patterns work in `let`, `const`, `for`, comprehensions and `with`. New names
become visible together when the entire pattern succeeds. A failure leaves
earlier iterator effects intact. Loops and comprehensions create fresh
bindings per row, so a closure can retain its own row.

A parallel assignment such as `left, right = right, left` evaluates its
right-hand side once and unpacks it with the same rules. U checks every
target and converts each value before writing any of them. If two names
refer to the same binding, as can happen with import aliases, U rejects
the assignment. Successful writes update existing bindings, so references
and closures see their new values. A failure leaves all pending writes
unapplied. Effects from evaluating the input, advancing an iterator or
running a callback still occur.

```u
let a, b = 1, 2
let current = &a
a, b = b, a
assert(*current == 2 && b == 1)

let input = range(6)
try {
    a, b = input
} except as error {
    assert(error.contains("too many values"))
}
assert((a, b) == (2, 1) && input.next() == Some(3))
```

An array or dictionary comprehension runs immediately. Clauses nest from
left to right. Filters short-circuit before later clauses. Dictionary keys
are evaluated before their values. A repeated key replaces the value and
keeps the key's original position. A parenthesized generator opens its
outer input immediately, captures visible bindings and defers all row work
until pulled. At most one cursor per active clause is retained. The cursor
closes on exhaustion or an uncaught failure. Native collection inputs still
obey snapshot rules. [Collection operations](collections.md) cover eager
and short-circuiting consumers.

```u
let factors = [2, 3, 5]
let scale = 2
let stream = (scale * n for n in factors)
factors[0] = 10
scale = 3
assert(stream.next() == Some(6))
assert(collect(stream) == [9, 15])
let rows = {i: n for i, n in enumerate(range(5, 0, -2))}
assert(rows.items() == [(0, 5), (1, 3), (2, 1)])
```

A pattern can qualify its constructor with the enum name. Each `_` payload
position is ignored, and a final `_` arm can handle remaining variants. A
method on an enum value binds its first parameter only when that parameter
names the owning enum. Associated functions can also be called on the enum.

### Suspend a function between rows

Choose a [generator function](grammar.md#generator-functions) when the
next row depends on local state or on a sequence of decisions. Each call
creates one cursor. Argument expressions and omitted defaults run when
calling the function. The first pull starts the body. Later pulls continue
from the last `yield`. Aliases advance the same cursor.

```u
let starts = 0
fn* totals(input: Iterator<int>, base: int = 0) -> Iterator<int> {
    starts += 1
    let total = base
    for n in input {
        if n < 0 { continue }
        total += n
        yield total
    }
}
let source = iter([4, -1, 5, 8])
let stream = totals(source, base: 2)
assert(starts == 0)
assert(stream.next() == Some(6))
assert(starts == 1)
assert(source.next() == Some(-1))
assert(collect(stream) == [11, 19])
assert(stream.next() == None)
```

A `yield from` statement opens its input when execution reaches that
statement. Each pull forwards at most one item. Once the input is
exhausted, that same pull continues in the outer generator. Source
operations and successful assignments are never replayed. Arrays and
dictionaries follow the usual copy rules, and references and object
instances keep their identity. A loop row retained by a closure or
reference survives subsequent iterations.

A bare `return`, the end of the body or an uncaught error releases the
activation. Further pulls produce `None`. A concrete result annotation
checks each item before publishing it. A failed check points at the
yielded value or the delegated source. A separate typed view of a dynamic
cursor has its own checks and can [resume after a rejected item](type-system.md#generator-functions).
Calling `next()` recursively on an active cursor reports an error.

Each suspended generator owns its current scopes, loop cursors and
delegated input. Leaving a consumer loop early keeps that state available
through any remaining cursor alias. An unreachable cycle can be collected.
U does not run user code to complete a suspended function during cleanup.
Finish a `with` or `try` region before yielding. For example, read a chunk
inside `with` and yield it afterward. A Python caller can consume the
[streaming token packer](../examples/python-host/README.md#pack-a-token-stream)
with ordinary iteration on the module's owner thread.

## Modules, execution and lifetime

The CLI supplies a map from each importing file and path to a canonical
module file, along with the checked source snapshots. Functions, methods and
field defaults resolve later imports relative to their defining source. The
interpreter first tries a U module prefix and its exported member, then a
whole module path, then the configured foreign loader. A private U member
cannot fall through to the foreign loader.

Each U module has its own scope with a shared prelude parent. Public
top-level declarations export live bindings. A successful initialization
is cached once per interpreter. Circular imports report their path. A failed
initialization does not publish partial exports. Retrying can load a corrected
file. Side effects that already occurred are not rolled back. Runtime errors
carry source spans and up to eight related import or call sites.

A top-level function captures the bindings visible at its declaration. U shares immutable groups of earlier names across functions. The names stay fixed, and reads see the current value in each captured cell. A later declaration cannot appear retroactively. A wildcard from an untyped Python module fills unresolved names only. For a module with a `.ui` interface, the wildcard imports the declarations in the interface.

The [execution engine guide](vm.md) describes both bytecode compilers.
In `auto` mode, the runtime attempts whole-program lowering before executing
the first statement. The scalar compiler supports typed variables, branches,
`while` and `range` loops, direct positional calls, recursion and scalar
`print` and `assert`. The general stack compiler also covers some strings
and collections. Interpreted programs and Python callers can still run
eligible typed numeric helpers as scalar bytecode, including branches and
loops. Use `--engine interpreter` to force tree evaluation or
`--engine bytecode` to require whole-program
bytecode. Both `run` and `test` accept these options.

Each Rust `Interpreter` retains its top-level scope across calls to `run`.
Embedders that precheck a project can pass `set_module_paths`,
`set_module_sources`, `set_expression_types`, `set_argument_types` and
`set_call_contracts`. `run_module` provides an independent module scope
and live public exports. An embedder using the CPython adapter can install
`set_exception_handler(u_python::PythonExceptions)` to preserve Python
exception objects during typed recovery.
The `set_foreign_module_loader_with_source` hook receives the canonical
importing file path on each uncached foreign module request. The session
caches foreign modules by their dotted names. With no graph, imports can
use the filesystem and configured roots. Calling `run` directly does not
perform project analysis. In that mode, annotate storage explicitly when
relying on static inference. `set_engine` selects an `Engine` directly.

The runtime limits nested evaluation and deeply nested value copies to
protect the host stack. It does not impose a time limit on ordinary loops.
The interpreter and its callback context belong to one thread. Callbacks
reuse the session's cache and configuration. A weak callback context expires
when the interpreter drops. Live U closures retain captured cells. The
interpreter periodically traces U-owned cycles and also collects at the end
of a run and during teardown. Embedders can call `collect_garbage` between
calls. External Rust handles keep their values reachable. When a host holds
a cyclic graph past interpreter shutdown, no later session collection can
reclaim that graph. Release such handles before dropping the interpreter.
Opaque host object graphs are outside the U collector, so hosts must release
their own callback registrations and references.
