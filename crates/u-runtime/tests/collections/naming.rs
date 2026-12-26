use super::{Interpreter, Value, execute, queries::checked, reject, run};
use std::rc::Rc;
use u_runtime::Engine;

#[test]
fn sorting_methods_are_stable_and_evaluate_every_key_once_in_order() {
    checked(
        r#"
let rows = [(2, "a"), (1, "b"), (2, "c"), (1, "d")]
let visits: [str] = []
fn score(row: (int, str)) -> int { visits.push(row[1]); row[0] }
assert(!rows.is_sorted(key: score))
assert(visits == ["a", "b", "c", "d"])
visits.clear()
let asc = rows.as_sorted(key: score)
assert(asc == [(1, "b"), (1, "d"), (2, "a"), (2, "c")])
assert(visits == ["a", "b", "c", "d"])
let desc = rows.to_sorted(reverse: true, key: |r| r[0])
assert(desc == [(2, "a"), (2, "c"), (1, "b"), (1, "d")])
assert(desc.is_sorted(key: score, reverse: true))
assert(rows[1] == (1, "b"))
let saved = &rows[1]
visits.clear()
rows.sort(key: score, reverse: true)
assert(visits == ["a", "b", "c", "d"] && rows == desc)
assert(try { *saved; false } except as e { e.contains("invalidated") })
const data = [4, 1, 3]
let change = data.sort
change()
assert(data == [1, 3, 4] && data.is_sorted())
let single = [7]
let slot = &single[0]
single.sort()
assert(*slot == 7 && single.is_sorted(reverse: true))
let empty: [int] = []
assert(empty.is_sorted() && empty.to_sorted().is_empty())
assert(["猫", "a", "α"].as_sorted() == ["a", "α", "猫"])
assert([false, true, false].to_sorted(reverse: true) == [true, false, false])
"#,
    );
}

#[test]
fn projections_share_nested_storage_and_only_views_address_source_slots() {
    checked(
        r#"
let rows: [[int]] = [[3], [1], [2]]
let shared = rows.as_sorted(key: |row| row[0])
let snapshot = rows.to_sorted(key: |row| row[0])
let reversed = rows.as_reversed()
let backwards = rows.to_reversed()
let original = &rows[1]
shared[0].push(8)
snapshot[0].push(9)
reversed[0][0] = 5
assert(backwards[0] == [5])
backwards[0][0] = 6
assert(rows == [[3], [1, 8, 9], [6]] && *original == [1, 8, 9])
assert(snapshot == [[1, 8, 9], [6], [3]] && backwards == [[6], [1, 8, 9], [3]])
shared[0] = [10]
let ordinary = reversed[1]
ordinary.clear()
assert(rows[1] == [10] && *original == [10] && reversed[1] == [10])
assert(snapshot[0] == [1, 8, 9] && backwards[1] == [1, 8, 9])
snapshot[0] = [11]
backwards[1] = [12]
assert(*original == [10])
let bad: any = "wrong"
assert(try { reversed[1].push(bad); false } except as e { e.contains("expected int") })
assert(try { snapshot[1].push(bad); false } except as e { e.contains("expected int") })
let nested = [{"x": [1]}]
let a = nested.shallow_copy()
let b = nested.deep_copy()
a[0]["x"].push(2)
b[0]["x"].push(3)
assert(nested[0]["x"] == [1, 2] && b[0]["x"] == [1, 3])
let groups: dict<str, [int]> = {"b": [1], "a": [2]}
let shared_map = groups.shallow_copy()
let copied_map = groups.deep_copy()
let keys = groups.to_keys()
let values = groups.as_values()
let pairs = groups.as_items()
let own_values = groups.to_values()
let own_pairs = groups.to_items()
let snapshots = groups.items()
values[0].push(3)
pairs[1][1].push(4)
shared_map["a"].push(5)
copied_map["a"].push(6)
own_values[0].push(7)
own_pairs[1][1].push(8)
groups.insert("c", [9])
assert(keys == ["b", "a"] && pairs == [("b", [1, 3, 7]), ("a", [2, 4, 5, 8])])
assert(groups["b"] == [1, 3, 7] && groups["a"] == [2, 4, 5, 8])
assert(copied_map["a"] == [2, 6] && own_values == [[1, 3, 7], [2, 4, 5, 8]])
assert(own_pairs == [("b", [1, 3, 7]), ("a", [2, 4, 5, 8])])
values[0] = [10]
pairs[1] = ("a", [11])
assert(groups == {"b": [10], "a": [11], "c": [9]})
assert(own_values[0] == [1, 3, 7] && own_pairs[1][1] == [2, 4, 5, 8])
assert(snapshots == [("b", [1]), ("a", [2])])
"#,
    );
}

#[test]
fn narrowing_does_not_install_a_new_storage_contract_on_a_dynamic_source() {
    // Converting an untyped row to a typed binding is a value conversion.
    // The dynamic source must still accept values outside that new contract.
    checked(
        r#"
let rows: any = [[1]]
let shared = rows.shallow_copy()
let checked_rows: [[int]] = rows.shallow_copy()
let widened: [[float]] = rows.as_sorted(key: |r| r[0])
let bad: any = "bad"
shared[0].push(bad)
assert(rows[0] == [1, "bad"] && checked_rows[0] == [1])
assert(try { checked_rows[0].push(bad); false } except as e { e.contains("expected int") })
assert(widened[0][0] / 2 == 0.5)
"#,
    );
}

#[test]
fn sorting_rejects_slot_edits_through_shallow_projections() {
    checked(
        r#"
let groups = {"x": [2, 1]}
let pairs = groups.as_items()
let slot = &groups["x"][0]
fn update(value: int) -> int { pairs[0][1][0] = 7; value }
assert(try { groups["x"].sort(key: update); false } except as e { e.contains("modified during sort") })
assert(*slot == 7 && groups["x"] == [7, 1])
groups.as_values()[0].sort()
assert(groups["x"] == [1, 7])
assert(try { *slot; false } except as e { e.contains("invalidated") })
"#,
    );
}

#[test]
fn a_saved_slot_write_cancels_every_nested_sort_and_preserves_sibling_references() {
    checked(
        r#"
let rows = [2, 1]
let first = &rows[0]
let second = &rows[1]
fn inner(n: int) -> int {
    let during = &rows[0]
    if n == 1 { *first = 7 }
    assert(*during == *first)
    n
}
fn outer(n: int) -> int {
    if n == 1 {
        assert(try { rows.sort(key: inner); false } except as e { e.contains("modified during sort") })
    }
    n
}
assert(try { rows.sort(key: outer); false } except as e { e.contains("modified during sort") })
assert(rows == [7, 1] && *first == 7 && *second == 1)
"#,
    );
}

#[test]
fn a_key_cannot_relabel_the_original_snapshot_with_a_new_contract() {
    checked(
        r#"
let source: any = ["bad"]
fn require_ints(items: &[int]) {}
fn change(item: any) -> int { source.clear(); require_ints(&source); 0 }
assert(try { let checked: [int] = source.as_sorted(key: change); false }
       except as e { e.contains("modified during sort") })
source = ["bad"]
assert(try { let checked: [int] = source.to_sorted(key: change); false }
       except as e { e.contains("expected int") })
"#,
    );
}

#[test]
fn key_errors_and_reentrant_edits_never_publish_a_partial_permutation() {
    for engine in [Engine::Interpreter, Engine::Auto] {
        for (edit, expected) in [
            ("rows.push(8)", "[3, 1, 2, 8]"),
            ("rows[0] = 8", "[8, 1, 2]"),
            ("rows[0:2] = [8, 9]", "[8, 9, 2]"),
            ("rows.reverse()", "[2, 1, 3]"),
            ("rows.clear()", "[]"),
        ] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let source = format!(
                "let rows=[3,1,2]; fn change(n: int) -> int {{ if n == 1 {{ {edit} }}; n }}; rows.sort(key: change)"
            );
            let error = execute(&mut vm, &source).unwrap_err();
            assert!(error.message.contains("modified during sort"), "{error}");
            assert_eq!(execute(&mut vm, "rows").unwrap().to_string(), expected);
        }
    }
    assert_eq!(
        run(r#"
let rows = [3, 1, 2]
let slot = &rows[0]
let seen = []
fn fail(n: int) -> int { seen.push(n); 1 / (n-1) }
assert(try { rows.sort(key: fail); false } except { true })
assert(*slot == 3 && rows == [3, 1, 2] && seen == [3, 1])
fn edit(n: int) -> int { rows.clear(); n }
assert(try { rows.as_sorted(key: edit); false } except as e { e.contains("modified during sort") })
rows = [3, 1, 2]
let result = rows.to_sorted(key: edit)
(rows, result)
"#,),
        "([], [1, 2, 3])"
    );
}

#[test]
fn dynamic_ordering_checks_keywords_domains_and_precision() {
    for name in ["sort", "as_sorted", "to_sorted", "is_sorted"] {
        for (items, args, message) in [
            ("[1]", "true", "named"),
            ("[]", "key: 0", "callable"),
            ("[]", "key: |x, y| x", "one positional"),
            ("[]", "key: rows.len", "one positional"),
            ("[]", "key: map", "one positional"),
            ("[]", "reverse: 1", "bool"),
            ("[1]", "unknown: 1", "unknown named"),
            ("[1, true]", "", "mix"),
            ("[[3]]", "", "numeric"),
            ("[3, 2, 1]", "key: |x| float(\"nan\")", "NaN"),
            ("[3, 2, float(\"nan\")]", "", "NaN"),
        ] {
            reject(
                &format!("let rows:any={items}; rows.{name}({args})"),
                message,
            );
        }
    }
    assert_eq!(
        run("let a:any=[9007199254740993,9007199254740992.0]; a.sort(); (a.is_sorted(),a[0]<a[1])"),
        "(true, true)"
    );
}

#[test]
fn deep_copy_rebuilds_shared_and_cyclic_objects_without_running_initializers() {
    let mut vm = Interpreter::default();
    let Value::Instance(object) = execute(
        &mut vm,
        r#"
let calls = 0
class Node {
    let data: [int] = [2]
    let link: any = ()
    fn init() { calls++ }
}
let node = Node()
node.link = node
fn create() -> Node {
    let d = {"a": node, "b": node}
    let clone = d.deep_copy()
    let n = clone["a"]
    assert(n != node && n == clone["b"] && n.link == n)
    assert(d.as_values()[0] == node && d.to_values()[0] == node)
    assert(d.items()[0][1] == node && d.to_items()[0][1] == node)
    let shared = [node].as_sorted(key: |x| x.data[0])
    let snapshot = [node].to_sorted(key: |x| x.data[0])
    assert(shared[0] == node && snapshot[0] == node)
    assert(shared.deep_copy()[0] != node && snapshot.deep_copy()[0] != node)
    n.data.push(4)
    assert(node.data == [2] && clone["b"].data == [2, 4] && calls == 1)
    let bad: any = "bad"
    assert(try { n.data.push(bad); false } except as e { e.contains("expected int") })
    n
}
create()
"#,
    )
    .unwrap() else {
        panic!("expected a copied U object")
    };
    let probe = Rc::downgrade(&object);
    drop(object);
    vm.collect_garbage();
    assert_eq!(probe.strong_count(), 0);
}

#[test]
fn only_a_recursive_copy_relinks_objects_to_the_new_array() {
    checked(
        r#"
class Entry { let data: any = [] }
let source = Entry()
source.data = [source]
let snapshot = source.data.to_sorted(key: |entry| 1)
assert(snapshot[0] == source)
let clone = source.data.deep_copy()
clone.sort(key: |entry| 1)
clone[0].data.push(7)
assert(clone.len() == 2 && clone[1] == 7 && source.data.len() == 1)
let payload = Some(source)
let tagged = [payload, payload]
let duplicate = tagged.deep_copy()
assert(duplicate[0] == duplicate[1] && duplicate[0] != tagged[0])
"#,
    );
}

#[test]
fn shallow_ordering_does_not_relink_the_previous_parent_after_key_callbacks() {
    checked(
        r#"
let root: any = [[[]]]
let saved = root[0].shallow_copy()
fn key(item: any) -> int {
    root[0].clear()
    saved[0].push(root.shallow_copy())
    0
}
let result = root[0].to_sorted(key: key)
assert(result.len() == 1 && result[0] == saved[0])
assert(root[0].is_empty() && saved[0][0][0].is_empty())

let parent: any = {"a": [{}]}
let rows = parent["a"].shallow_copy()
fn link(item: any) -> int {
    parent["a"].clear()
    rows[0].insert("back", parent.as_items())
    0
}
let result2 = parent["a"].to_sorted(key: link)
assert(result2.len() == 1 && result2[0] == rows[0])
assert(parent["a"].is_empty() && rows[0]["back"][0][1].is_empty())
"#,
    );
}

#[test]
fn deep_dictionary_projections_preserve_shared_enum_payloads_and_callback_receivers() {
    checked(
        r#"
class Node {
    let n = 0
    let link: any = ()
    let saved: any = ()
    let callback: any = ()
    fn bump() -> int: self.n++
    fn init() { self.saved = self.bump; self.callback = || self.bump() }
}
enum Packet { Row(dict<str,[Node]>) }
let first = Node()
let second = Node()
first.link = second
second.link = first
let wrapper = Row({"a": [first, second]})
let original = match wrapper { Row(rows): rows["a"][0] }
let source = {"a": (wrapper, original), "b": (wrapper, original)}
let items = source.to_items().deep_copy()
let values = source.as_values().deep_copy()
let copy = items[0][1][1]
let payload = match items[1][1][0] { Row(rows): rows["a"][0] }
assert(copy != original && copy == payload && copy.link.link == copy)
assert(values[0][1] == values[1][1] && values[0][1] != copy)
assert(copy.bump() == 0 && payload.n == 1 && first.n == 0)
assert(copy.saved() == 0 && first.n == 1)
assert(copy.callback() == 1 && first.n == 2 && copy.n == 1)
"#,
    );
}

#[test]
fn explicit_handles_keep_identity_and_shallow_copies_cannot_close_value_cycles() {
    assert_eq!(
        run(r#"
let values = [1]
let cursor = range(3)
let copies = [(&values, values.push, cursor)].deep_copy()
copies[0][0].push(2)
copies[0][1](3)
class Counter { let n = 0 }
impl Iterator<int> for Counter { fn next() -> Option<int>: Some(self.n++) }
class Callback { let n = 0 }
impl fn() -> int for Callback { self.n++ }
let counter = Counter()
let callback = Callback()
let handles = [(counter, callback)].deep_copy()
assert(handles[0][0].next() == Some(0) && counter.next() == Some(1))
assert(handles[0][1]() == 0 && callback() == 1)
(values, copies[0][2].next(), cursor.next())
"#,),
        "([1, 2, 3], Some(0), Some(1))"
    );
    // Calls copy a shallow result before insertion. A direct assignment
    // can still try to close a native cycle and must fail atomically.
    checked(
        r#"
let rows: any = [[]]
rows[0].push(rows.shallow_copy())
assert(rows == [[[[]]]])
let d: any = {1: {}}
d[1].insert(0, d.shallow_copy())
assert(d[1][0] == {1:{}})
"#,
    );
    for operation in [
        "let rows:any=[[1]]; rows[0][0]=rows.as_reversed()",
        "let rows:any=[[1]]; rows[0][0]=rows.to_reversed()",
        "let d:any={1:{}}; d[1][0]=d.shallow_copy()",
        "let d:any={1:[0]}; d[1][0]=d.as_items()",
        "let d:any={1:[0]}; d[1][0]=d.to_values()",
    ] {
        reject(operation, "cycle");
    }
}

#[test]
fn snake_case_queries_preserve_optional_units_and_eager_dictionary_fallbacks() {
    checked(
        r#"
let a = [4, 8, 4]
assert(a.index_of(4) == 0 && a.find_index(4) == Some(0))
assert(a.find_index(9) == None && a.get_option(-1) == Some(4))
assert(a.get_option(-4) == None && a.remove_at_option(3) == None)
assert(a.remove_at(-2) == 8 && a.remove_at_option(0) == Some(4))
assert(a.pop_option() == Some(4) && a.pop_option() == None && a.is_empty())
let unit = [()]
assert(unit.get_option(0) == Some(()) && unit.pop_option() == Some(()))
let table = {"x": ()}
assert(table.contains_key("x") && table.get_option("x") == Some(()))
assert(table.remove_option("x") == Some(()) && table.remove_option("x") == None)
assert(table.is_empty())
let groups: dict<str,[int]> = {}
let add = groups.get_or_insert
add("x", []).push(1)
groups.get_or("x", []).push(2)
let snapshot = groups.get_or_insert("x", [])
snapshot.push(3)
assert(groups["x"] == [1, 2] && groups.get_or("absent", [5]) == [5])
assert(!groups.contains_key("absent"))
let count = 0
let ids = {"x": 5}
assert(ids.get_or("x", count++) == 5 && count == 1)
assert(ids.get_or_insert("x", count++) == 5 && count == 2)
assert(ids.get_or_insert("y", count++) == 2 && ids["y"] == 2)
let bad: any = "bad"
assert(try { ids.get_or("x", bad); false } except as e { e.contains("expected int") })
let vocab: dict<str, int> = {}
let indexes = (vocab.get_or_insert(w, vocab.len()) for w in ["a", "a", "b"])
assert(collect(indexes) == [0, 0, 1])
"#,
    );
    reject("[1].index_of(2)", "not found");
    reject("[1].remove_at(2)", "out of bounds");
    reject(r#"{"x":1}.get_or("x")"#, "2 arguments");
    reject(r#"{"x":1}.get_or_insert("x", default: 1)"#, "positional");
}

#[test]
fn string_aliases_keep_unicode_and_projection_semantics() {
    checked(
        r#"
let text = "  Straße  "
assert("".is_empty() && text.to_trimmed() == "Straße")
assert(text.to_uppercase() == text.upper() && text.to_lowercase() == text.lower())
assert(text.starts_with("  S") && text.ends_with("e  "))
assert(text.to_replaced("ß", "ss") == text.replace("ß", "ss"))
assert("a\r\nb\n".split_lines() == ["a", "b"])
let words = [" Cat ", "car", "hello"]
let chosen = (s.to_trimmed().to_uppercase() for s in words if s.to_trimmed().to_lowercase().starts_with("ca"))
assert(collect(chosen) == ["CAT", "CAR"])
"#,
    );
}
