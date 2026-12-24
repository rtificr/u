//! The CLI resolves prelude names and exercises the real cursor and host boundaries.
use super::{cli, fs, run_both};

#[test]
fn saved_functions_snapshot_collections_and_share_cursor_positions() {
    let dir = tempfile::tempdir().unwrap();
    run_both(
        dir.path(),
        r#"
let transform = map
let select = filter
let take = next
let open = iter

let source = [[1], [2], [3]]
let calls = 0
fn score(row: [int], weight: int) -> int {
    calls += 1
    row[0] * weight
}
let rows: Iterator<int> = transform(score, ...(source, [10, 20, 30]), strict: true)
source[0][0] = 99
assert(calls == 0)
assert(take(rows) == 10 && calls == 1)
assert(rows.next() == Some(40))
assert(collect(rows) == [90] && calls == 3)
assert(take(rows, -1) == -1)

let shared = open(range(7))
let pairs = transform(|a, b| 10 * a + b, shared, shared)
assert(take(pairs) == 1)
assert(shared.next() == Some(2))
assert(collect(pairs) == [34, 56])
let columns = [[1, 2], [10, 20]]
let flags = {"strict": true}
assert(collect(transform(|a, b| a + b, ...columns, ...:flags)) == [11, 22])

let groups: [[int]] = [[], [0], [], [1, 2]]
assert(collect(select((), groups)) == [[0], [1, 2]])
fn alter(row: [int]) -> bool { row.clear(); true }
assert(collect(select(alter, groups)) == groups)
assert(collect(select(|n| n % 2, range(6))) == [1, 3, 5])
assert(collect(select((), ["", "cat", ""])) == ["cat"])
let cursor = open([(), ()])
let unit: any = take(cursor, 9)
assert(unit == () && cursor.next() == Some(()))
let missing: any = take(cursor, 9)
assert(missing == 9)
"#,
    );
}

#[test]
fn fixed_callback_types_preserve_input_counts_and_fallback_types() {
    let dir = tempfile::tempdir().unwrap();
    run_both(
        dir.path(),
        r#"
let combine: fn(fn(int, int) -> int, [int], [int]) -> Iterator<int> = map
let keep: fn((), [int]) -> Iterator<int> = filter
let take: fn(Iterator<int>, int) -> int = next
let open: fn(fn() -> int, int) -> Iterator<int> = iter
let values = combine(|x, y| x + y, [1, 2], [10, 20])
fn read() -> int: take(values, 0)
assert(collect(open(read, 0)) == [11, 22])
assert(collect(keep((), [0, 2, 0, 1])) == [2, 1])

let transform: any = map
let select: any = filter
let get: any = next
let cursor: any = iter
let rows = transform(int, select((), cursor(["", "7"])))
assert(get(rows) == 7 && get(rows, -1) == -1)
"#,
    );
    for source in [
        "let f: fn(fn(int) -> int) -> Iterator<int> = map",
        "let f: fn(fn(str) -> int, [int]) -> Iterator<int> = map",
        "let f: fn(fn(int) -> bool, [str]) -> Iterator<str> = filter",
        "let f: fn([int], int) -> int = next",
        "let f: fn(fn(int) -> int, int) -> Iterator<int> = iter",
    ] {
        let check = cli(dir.path(), &["check", "-c", source]);
        assert!(
            !check.ok && check.err.contains("positional callback"),
            "{source}: {}",
            check.err
        );
    }
}

#[test]
fn next_evaluates_its_fallback_before_pulling_and_reports_exhaustion() {
    let dir = tempfile::tempdir().unwrap();
    run_both(
        dir.path(),
        r#"
let trace: [int] = []
fn fallback() -> int { trace.append(-1); -1 }
fn record(n: int) -> int { trace.append(n); n }
fn broken() -> int { raise "missing fallback" }
let rows = map(record, [5])
let detail = try { next(rows, broken()); "" } except as e { e }
assert(detail == "missing fallback" && len(trace) == 0)
assert(next(rows, fallback()) == 5 && trace == [-1, 5])
assert(next(rows, fallback()) == -1 && trace == [-1, 5, -1])
let end = try { next(rows); "" } except as e { e }
assert(end == "next: iterator is exhausted")
assert(rows.next() == None)

class Counter { let position = 0 }
impl Iterator<int> for Counter {
    fn next() -> Option<int> {
        if self.position == 2 { return None }
        self.position += 1
        Some(self.position)
    }
}
let count = Counter()
assert(next(count) == 1 && count.next() == Some(2) && next(count, 0) == 0)
"#,
    );
}

#[test]
fn strict_map_mismatches_consume_only_the_needed_inputs_and_support_retry() {
    let dir = tempfile::tempdir().unwrap();
    run_both(
        dir.path(),
        r#"
let ids = range(4)
let rows = map(|a, b| a + b, ids, [10], strict: true)
assert(next(rows) == 10)
let shorter = try { next(rows, -1); "" } except as e { e }
assert(shorter == "map() argument 2 is shorter than argument 1")
assert(next(ids) == 2)
let again = try { rows.next(); "" } except as e { e }
assert(again == shorter && next(rows, -1) == -1)

let last = range(2)
let wide = map(|a, b, c| a + b + c, range(0), range(1), last, strict: true)
let longer = try { wide.next(); "" } except as e { e }
assert(longer == "map() argument 2 is longer than argument 1")
assert(next(last) == 0)
let third = try { wide.next(); "" } except as e { e }
assert(third == "map() argument 3 is longer than arguments 1-2")
assert(wide.next() == None)

let tail = range(4)
let short = map(|a, b| a + b, tail, [10])
assert(collect(short) == [10])
assert(short.next() == None && next(tail) == 2)
"#,
    );
}

#[test]
fn callback_failures_release_the_adapter_and_a_sentinel_stops_it_permanently() {
    let dir = tempfile::tempdir().unwrap();
    run_both(
        dir.path(),
        r#"
let probes = 0
fn read() -> int {
    probes += 1
    if probes == 2: raise "temporary read failure"
    if probes == 4: 0 else: probes
}
let open = iter
let cursor: Iterator<int> = open(read, 0)
assert(probes == 0 && next(cursor) == 1)
let error = try { next(cursor, 77); "" } except as e { e }
assert(error == "temporary read failure")
assert(next(cursor) == 3 && cursor.next() == None)
assert(next(cursor, 77) == 77 && probes == 4)

let nan = float("nan")
fn readNan() -> float: nan
let observed = next(iter(readNan, nan))
assert(observed != observed)

fn convert(n: int) -> int {
    if n == 1: raise "rejected row"
    n
}
let mapped = map(convert, range(3))
let kept = filter(convert, range(3))
assert(next(mapped) == 0)
let failed = try { next(mapped, -1); "" } except as e { e }
let rejected = try { next(kept, -1); "" } except as e { e }
assert(failed == "rejected row" && rejected == failed)
assert(next(mapped) == 2 && next(kept) == 2)
"#,
    );
}

#[test]
fn local_declarations_and_explicit_imports_can_shadow_stream_functions() {
    let dir = tempfile::tempdir().unwrap();
    let definitions = r#"
fn map(x: int) -> int: x + 1
fn filter(x: int) -> int: x + 2
fn next(x: int) -> int: x + 3
fn iter(x: int) -> int: x + 4
"#;
    let calls = "assert(iter(next(filter(map(1)))) == 11)";
    run_both(dir.path(), &format!("{definitions}{calls}"));
    fs::write(
        dir.path().join("custom.u"),
        definitions.replace("fn ", "pub fn "),
    )
    .unwrap();
    run_both(
        dir.path(),
        &format!("use custom.{{map, filter, next, iter}}\n{calls}"),
    );
    run_both(dir.path(), &format!("use custom.*\n{calls}"));
}

#[test]
fn invalid_aliases_are_checked_at_the_known_or_dynamic_call_boundary() {
    let dir = tempfile::tempdir().unwrap();
    for (name, call, static_error, dynamic_error) in [
        ("map", "f(int)", "missing required", "at least one iterable"),
        (
            "map",
            "f(int, [1], strict: 1)",
            "expected type bool",
            "expected bool",
        ),
        (
            "map",
            "f(int, items: [1])",
            "positional",
            "unknown named argument",
        ),
        (
            "filter",
            "f((), [1], 3)",
            "at most 2",
            "predicate and an iterable",
        ),
        (
            "filter",
            "f(predicate: (), items: [1])",
            "positional",
            "filter accepts positional",
        ),
        (
            "next",
            "f([1], 9)",
            "next expects an iterator",
            "next expects an iterator",
        ),
        (
            "next",
            "f(range(1), fallback: 0)",
            "positional",
            "next accepts positional",
        ),
        (
            "iter",
            "f([1], 1)",
            "positional callback",
            "iter expects a callable",
        ),
        (
            "iter",
            "f(|n: int| n, 0)",
            "positional callback",
            "callback cannot accept 0 positional",
        ),
        (
            "iter",
            "f(|| 7, sentinel: 0)",
            "positional",
            "iter accepts positional",
        ),
    ] {
        let known = format!("let f = {name}\n{call}");
        let check = cli(dir.path(), &["check", "-c", &known]);
        assert!(
            !check.ok && check.err.contains(static_error),
            "{known}: {}",
            check.err
        );

        let dynamic = format!("let f: any = {name}\n{call}");
        let check = cli(dir.path(), &["check", "-c", &dynamic]);
        assert!(check.ok, "{dynamic}: {}", check.err);
        let run = cli(dir.path(), &["run", "-c", &dynamic]);
        assert!(
            !run.ok && run.err.contains(dynamic_error),
            "{dynamic}: {}",
            run.err
        );
    }
}

#[cfg(feature = "python")]
#[test]
fn python_and_u_share_cursor_progress_truth_tests_and_exception_identity() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("stream_host.py"),
        r#"
failure = LookupError("transient")

class Cursor:
    def __init__(self):
        self.position = 0
    def __iter__(self):
        return self
    def __next__(self):
        index = self.position
        self.position += 1
        if index == 1:
            raise failure
        if index >= 4:
            raise StopIteration
        return index

class Rows:
    opened = 0
    def __iter__(self):
        self.opened += 1
        return iter([None, 5])

def twice(n):
    return n * 2

def predicate(n):
    if n == 1:
        raise failure
    return n

def supplier():
    return iter(["  cat  ", " ", "owl", "", "end"]).__next__

class Marker:
    def __eq__(self, other):
        raise AssertionError("matching marker must stop by identity")

marker = Marker()

def same_marker():
    return marker

def finished():
    raise StopIteration

def reference():
    inputs = iter([2, 3, 4, 5, 0, 11])
    values = iter(inputs.__next__, 0)
    chosen = filter(lambda n: n % 2, values)
    products = map(lambda a, b: a * b, chosen, [10, 20, 30])
    return list(products), next(inputs, -1)
"#,
    )
    .unwrap();
    run_both(
        dir.path(),
        r#"
use stream_host as host
use python
use builtins
use operator

let inputs = iter([2, 3, 4, 5, 0, 11])
fn read() -> int: next(inputs, 0)
let chosen = filter(|n| n % 2, iter(read, 0))
let products = map(|a, b| a * b, chosen, [10, 20, 30])
assert((collect(products), next(inputs, -1)) == host.reference())

let cursor = host.Cursor()
let rows = map(host.twice, cursor)
assert(cursor.position == 0 && next(rows) == 0)
let failed = try { next(rows, -1); false } except builtins.LookupError as e {
    operator.is_(e, host.failure)
}
assert(failed && next(rows) == 4)
assert(next(cursor) == 3 && next(rows, -1) == -1)

let selected = filter(host.predicate, range(3))
let caught = try { next(selected); false } except builtins.LookupError as e {
    operator.is_(e, host.failure)
}
assert(caught && next(selected) == 2)

let values = host.Rows()
let rejected = try { next(values, 9); false } except { true }
assert(rejected && values.opened == 0)
let stream = iter(values)
let yielded: any = next(stream, 9)
assert(values.opened == 1 && yielded == ())
assert(next(stream) == 5 && next(stream, 9) == 9)
let stopped = try { python.next(stream); false } except builtins.StopIteration { true }
assert(stopped)

let lines = iter(host.supplier(), "")
let clean = map(|s: str| s.strip(), lines)
assert(python.list(filter((), clean)) == ["cat", "owl"])
assert(iter(host.same_marker, host.marker).next() == None)
assert(next(iter(host.finished, 0), 7) == 7)
"#,
    );
}

#[cfg(feature = "python")]
#[test]
fn untyped_python_wildcards_only_fill_missing_names_in_their_lexical_scope() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("shadow.py"),
        r#"
def unexpected(*args, **kwargs):
    raise AssertionError("wildcard replaced a prelude function")

iter = next = filter = map = unexpected
existing = 99
def later(x):
    return x + 10
def explicit(x):
    return x + 20
def helper(x):
    return x * 2
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("preferred.py"),
        "def explicit(x): return x + 30\n",
    )
    .unwrap();
    run_both(
        dir.path(),
        r#"
let existing = 4
use shadow.*
assert(existing == 4 && helper(6) == 12)
let saved = later
fn before(x: int) -> int: later(x)
let later = |x: int| x + 100
use preferred.explicit
assert(saved(2) == 12 && before(2) == 12 && later(2) == 102)
assert(explicit(2) == 32)
let inputs = iter([0, 1, 2])
let rows = map(|x| x + 1, filter((), inputs))
assert(next(rows) == 2 && next(rows) == 3 && next(rows, 0) == 0)
"#,
    );
}

#[cfg(feature = "python")]
#[test]
fn declared_python_wildcards_use_the_interface_even_when_python_exports_differ() {
    let dir = tempfile::tempdir().unwrap();
    // An extra Python attribute must not replace a typechecked prelude call.
    fs::write(
        dir.path().join("extras.py"),
        r#"
def value():
    return 19
def map(*args, **kwargs):
    raise AssertionError("undeclared Python map took over")
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("extras.ui"),
        "module extras\nfn value() -> int\n",
    )
    .unwrap();
    run_both(
        dir.path(),
        r#"
use extras.*
assert(value() == 19)
assert(collect(map(|n| n + 1, [1, 2])) == [2, 3])
"#,
    );

    // The declared next attribute is available despite its omission from __all__.
    fs::write(
        dir.path().join("typed_streams.py"),
        "__all__ = ['map']\ndef map(x): return x + 2\ndef next(x): return x * 3\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("typed_streams.ui"),
        "module typed_streams\nfn map(x: int) -> int\nfn next(x: int) -> int\n",
    )
    .unwrap();
    run_both(
        dir.path(),
        "use typed_streams.*\nassert(next(map(4)) == 18)",
    );
}
