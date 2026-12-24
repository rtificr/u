//! Loop bodies shared by ordinary, erased and checked callers.
use super::{check, failure};

#[test]
fn repeated_calls_keep_implicit_and_typed_locals_separate_across_polls() {
    check(
        r#"
let i = 91
fn affine(i: int) -> float: i * 0.5 + 1.0
fn implicit(n: any) -> any {
    let total = 0
    for i in range(n) { total += i * 3 + 1 }
    total
}
fn typed(n: int) -> float {
    let total: float = 0.0
    for i in range(n) { total += affine(i) }
    total
}
(implicit(4097), typed(4098), implicit(-1), typed(0), implicit(3), typed(3), i)
"#,
        "(25176065, 4201474.5, 0, 0, 12, 4.5, 91)",
    );
}

#[test]
fn shadowed_helper_resolves_again_on_each_activation() {
    check(
        r#"
let calls = 0
fn affine(i: int) -> float: i * 0.5 + 1.0
fn effect(i: int) -> int { calls += 1; i + calls }
fn fold(n: any, affine: any) -> any {
    let total = 0.0
    for i in range(n) { total += affine(i) }
    total
}
(fold(3, effect), fold(4, affine), fold(1, effect), calls)
"#,
        "(9, 7, 4, 4)",
    );
}

#[test]
fn helper_overflow_keeps_the_last_successful_store_and_original_call_chain() {
    // The first 2,049 offsets fit. Restarting would repeat the call argument.
    failure(
        r#"
let calls = 0
let i = 91
let last = 0
fn offset(i: int) -> int: 9223372036854773759 + i
fn consume(limit: any) {
    for i in range(limit) { last = offset(i) }
}
fn run() { consume(2051 + calls++) }
run()
"#,
        "integer overflow",
        "9223372036854773759 + i",
        "(last, i, calls)",
        "(9223372036854775807, 91, 1)",
    );
}

#[test]
fn counts_follow_rebinding_between_pulls_but_references_keep_the_old_slot() {
    check(
        r#"
let seen: [int] = []
let counts: dict<str, int> = {"b": 40}
let original = &counts["b"]
let word = "outside"
fn* words() -> Iterator<str> {
    yield "b"
    seen.append(counts["b"])
    yield "a"
    seen.append(counts["a"])
    counts = {"c": 6}
    yield "b"
    yield "a"
    yield "b"
}
for word in words() { counts[word] = counts.get(word, 0) + 1 }
(counts.items(), *original, seen, word)
"#,
        "([(c, 6), (b, 2), (a, 1)], 41, [41, 1], outside)",
    );
}

#[test]
fn a_live_count_contract_can_change_without_replacing_the_allocation() {
    check(
        r#"
let counts: any = {}
fn* words() -> Iterator<str> {
    yield "a"
    counts.clear()
    let narrowed: &dict<str, float> = &counts
    yield "b"
    yield "a"
}
for word in words() { counts[word] = counts.get(word, 0) + 1 }
(counts.items(), counts["a"] / 2, counts["b"] / 2)
"#,
        "([(b, 1), (a, 1)], 0.5, 0.5)",
    );
}

#[test]
fn a_count_read_can_have_an_effectful_default_or_a_different_key() {
    check(
        r#"
let calls = 0
let counts: dict<str, int> = {"a": 1}
fn initial() -> int { calls += 1; counts["a"] += 1; 7 }
for word in ["a", "b", "a"] { counts[word] = counts.get(word, initial()) + 1 }
let key = "a"
for word in ["c", "d"] { counts[word] = counts.get(key, 0) + 1 }
(counts.items(), calls)
"#,
        "([(a, 6), (b, 8), (c, 7), (d, 7)], 3)",
    );
}

#[test]
fn count_overflow_stops_after_the_failing_key() {
    failure(
        r#"
let counts: dict<str, int> = {"a": 9223372036854775806}
let word = "outside"
let rows = iter(["a", "b", "a", "c"])
fn count() {
    for word in rows { counts[word] = counts.get(word, 0) + 1 }
}
fn run() { count() }
run()
"#,
        "integer overflow",
        "counts.get(word, 0) + 1",
        "(counts.items(), word, rows.next())",
        "([(a, 9223372036854775807), (b, 1)], outside, Some(c))",
    );
}
