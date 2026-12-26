//! Live projections are ordinary arrays at value boundaries. A receiver or
//! a reference addresses the selected storage even after order changes.
use super::{Interpreter, Value, execute, queries::checked, reject};
use std::rc::Rc;
use u_runtime::Engine;

#[test]
fn by_value_and_reference_parameters_observe_different_storage() {
    checked(
        r#"
fn edit(values: [int]) -> [int] { values[0] = 5; values.push(6); values }
fn set_first(values: &[int], n: int) { values[0] = n }
fn bump(value: &int) { *value += 1 }
let a = [2, 1]
let v: [int] = a.as_sorted()
v[0] = 9
assert(a == [2, 9] && v == [9, 2])
a[1] = 3
assert(v == [3, 2])
let copied = v
let borrowed = &v
assert(edit(v) == [5, 2, 6])
assert(edit(a.as_reversed()) == [5, 2, 6])
assert(edit(values: a.as_sorted()) == [5, 3, 6])
assert(a == [2, 3] && v == [3, 2])
set_first(borrowed, 11)
bump(&v[-1])
assert(a == [3, 11] && copied == [3, 2])
let snapshot = a.to_sorted()
set_first(&snapshot, 88)
assert(snapshot == [88, 11] && a == [3, 11])
let saved = &v[0]
v = [222]
*saved = 7
assert(a == [3, 7] && borrowed[0] == 222)
"#,
    );
}

#[test]
fn nested_values_detach_on_calls_including_fresh_views_and_shallow_snapshots() {
    checked(
        r#"
let rows = [[1], [2]]
fn edit(xs: [[int]] = rows.as_reversed()) {
    xs[0].push(9)
    xs[1] = []
}
fn edit_live(xs: &[[int]]) {
    xs[0].push(5)
    xs[1] = [4]
}
let v = rows.as_reversed()
let copy = v
let snapshot = rows.to_reversed()
edit()
edit(v)
edit(rows.as_reversed())
edit(rows.to_sorted(key: |x| x[0]))
edit(rows.to_reversed())
edit(snapshot)
assert(rows == [[1], [2]])
edit_live(&v)
assert(rows == [[4], [2, 5]] && v == [[2, 5], [4]])
assert(snapshot == [[2, 5], [1]] && copy == [[2], [1]])
edit_live(&snapshot)
assert(rows == [[4], [2, 5, 5]] && snapshot == [[2, 5, 5], [4]])
"#,
    );
}

#[test]
fn views_compose_by_position_handle_equal_keys_and_capture_temporary_storage() {
    checked(
        r#"
let data = [3, 1, 1, 2]
let sorted_view = data.as_sorted()
let reverse = sorted_view.as_reversed()
let same = reverse.as_sorted(reverse: true)
same[-1] = 7
assert(data == [3, 7, 1, 2])
let first = &sorted_view[0]
sorted_view.reverse()
assert(reverse == sorted_view && reverse == [3, 2, 1, 7])
sorted_view.sort()
assert(sorted_view == [1, 2, 3, 7] && reverse == [3, 2, 1, 7])
assert(data == [3, 7, 1, 2] && *first == 7)
let method = sorted_view.reverse
method()
sorted_view[0]++
assert(data == [3, 8, 1, 2] && *first == 8)
let tmp = [3, 2, 1].as_reversed()
tmp[0] = 9
assert(tmp == [9, 2, 3])
let rt = tmp.as_reversed().as_reversed().as_sorted()
rt[0] -= 1
assert(tmp == [9, 1, 3])
"#,
    );
}

#[test]
fn dictionary_views_keep_keys_and_slot_references_on_live_storage() {
    checked(
        r#"
let m = {"b": 5, "a": 2}
let values: [int] = m.as_values()
let entries: [(str, int)] = m.as_items()
let old = m.to_items()
let value = &values[-1]
let entry = &entries[0]
values[0] *= 2
assert(m["b"] == 10 && *entry == ("b", 10))
entries[1] = ("a", 7)
assert(*value == 7)
*entry = ("b", 3)
assert(m["b"] == 3 && values == [3, 7])
let sorted_values = values.as_sorted(reverse: true)
sorted_values[0] = 12
assert(m == {"b": 3, "a": 12})
assert(try { entries[0] = ("a", 9); false } except as e { e.contains("key") })
assert(m["b"] == 3 && m["a"] == 12)
m.insert("c", 40)
m.update({"b": 10})
m.remove_option("c")
assert(old == [("b",5), ("a",2)] && entries == [("b",10),("a",12)])
m.remove_option("a")
m.insert("a", 13)
assert(try { values.len(); false } except as e { e.contains("invalidated") })
assert(try { entries[0]; false } except as e { e.contains("invalidated") })
assert(try { *value; false } except as e { e.contains("invalidated") })
assert(*entry == ("b", 10))
"#,
    );
}

#[test]
fn views_allow_fixed_size_slice_updates_and_reject_partial_writes() {
    checked(
        r#"
let rows = [4, 1, 3, 2]
let v = rows.as_sorted()
let h = &rows[1]
let result = v[:2] = [10, 20]
assert(result == [10, 20] && rows == [4, 10, 3, 20] && *h == 10)
v[::-2] = [40, 30]
assert(rows == [40, 10, 3, 30] && v[1:3] == [30, 3])
v[:] = v[::-1]
assert(rows == [10, 40, 30, 3])
let wrong: any = [1, 2, 3, "bad"]
assert(try { v[:] = wrong; false } except as e { e.contains("expected int") })
assert(try { v[:2] = [5]; false } except as e { e.contains("resize") })
assert(try { v[1:2] = [1, 2]; false } except as e { e.contains("resize") })
assert(rows == [10, 40, 30, 3])
let m = {"a": 1, "b": 2}
let entries = m.as_items()
entries[:] = [("a", 9), ("b", 7)]
assert(m == {"a": 9, "b": 7})
assert(try { entries[:] = [("a", 1), ("a", 2)]; false } except as e { e.contains("key") })
assert(m == {"a": 9, "b": 7})
let values = m.as_values()
values[::-1] = [8, 11]
assert(m == {"a": 11, "b": 8})
"#,
    );
}

#[test]
fn reads_are_consistent_for_fresh_and_named_projections() {
    checked(
        r#"
let xs = [4, 3, 2, 1]
let v = xs.as_reversed()
assert(v.len() == 4 && len(v) == 4 && !v.is_empty())
assert(v.is_sorted() && v.contains(2) && 3 in v)
assert(v.index_of(4) == 3 && v.find_index(0) == None && v.get_option(-1) == Some(4))
assert(xs.as_reversed() == [1, 2, 3, 4])
assert(xs.as_reversed() + [5] == [1, 2, 3, 4, 5])
assert(2 * [2, 1].as_reversed() == [1, 2, 1, 2])
assert(collect(v.iter()) == [1, 2, 3, 4])
assert(collect(reversed(v)) == xs && sum(v) == 10)
assert([x + 1 for x in v] == [2, 3, 4, 5])
let a, b, c, d = xs.as_reversed()
assert((a, b, c, d) == (1, 2, 3, 4))
let empty: [int] = []
let e = empty.as_reversed()
empty.push(3)
assert(e.is_empty() && !bool(e) && len(e) == 0)
"#,
    );
}

#[test]
fn structural_edits_invalidate_only_affected_projections_and_never_retarget_a_slot() {
    checked(
        r#"
let xs = [5, 1, 3]
let begin = &xs[0]
let v = xs.as_reversed()
let by_key = v.as_sorted()
let saved = &v[1]
xs.push(9)
let longer = xs.as_sorted()
xs.pop()
assert(v == [3, 1, 5] && by_key == [1, 3, 5])
assert(try { longer[0]; false } except as e { e.contains("invalidated") })
xs.remove_at(2)
xs.push(100)
assert(try { by_key[0] = 9; false } except as e { e.contains("invalidated") })
assert(try { let copy = v; false } except as e { e.contains("invalidated") })
assert(*saved == 1 && *begin == 5 && xs == [5, 1, 100])
let more = xs.as_reversed()
let read = more.len
xs.reverse()
assert(try { read(); false } except as e { e.contains("invalidated") })
assert(try { *saved; false } except as e { e.contains("invalidated") })
"#,
    );
    for operation in [
        "push(4)",
        "append(3)",
        "extend([1])",
        "insert(1,9)",
        "pop()",
        "pop_option()",
        "remove(1)",
        "remove_at(0)",
        "remove_at_option(1)",
        "clear()",
    ] {
        reject(
            &format!("let view = [3, 2].as_reversed(); view.{operation}"),
            "resize",
        );
    }
}

#[test]
fn key_callbacks_cannot_reorder_over_live_edits() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        for (mutation, expected) in [
            ("xs.push(9)", "[3, 2, 1, 9]"),
            ("xs[1] = 7", "[3, 7, 1]"),
            ("view[0] = 8", "[3, 2, 8]"),
            ("view.reverse()", "[3, 2, 1]"),
            ("xs.remove_at(0)", "[2, 1]"),
            ("view[:] = [3, 4, 5]", "[5, 4, 3]"),
        ] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            let source = format!(
                "let xs=[3,2,1]; let view=xs.as_reversed(); fn key(n:int)->int {{ if n==2 {{ {mutation} }}; n }}; view.sort(key: key)"
            );
            let err = execute(&mut vm, &source).unwrap_err();
            assert!(err.message.contains("modified during sort"), "{err}");
            assert_eq!(execute(&mut vm, "xs").unwrap().to_string(), expected);
        }
    }
    checked(
        r#"
let counts = {"a": 2, "b": 3}
let view = counts.as_values()
fn change(v: int) -> int { counts.update({"b": 6}); v }
assert(try { view.sort(key: change); false } except as e { e.contains("modified during sort") })
assert(counts["b"] == 6 && view == [2, 6])
"#,
    );
}

#[test]
fn typed_reads_during_a_key_callback_preserve_the_pending_order() {
    checked(
        r#"
let rows: any = [(3, 1), (2, 2)]
fn count(items: &[(int,int)]) -> int: items.len()
fn by_first(row: (int,int)) -> int: row[0] + count(&rows)
rows.sort(key: by_first)
assert(rows == [(2, 2), (3, 1)])
let table: any = {"x": (3, 1), "y": (2, 2)}
let values = table.as_values()
fn by_second(row: (int,int)) -> int: -row[1] + count(&values)
values.sort(key: by_second)
assert(values == [(2, 2), (3, 1)] && table["x"] == (3, 1))
"#,
    );
}

#[test]
fn checked_views_reuse_the_contract_of_the_original_collection() {
    checked(
        r#"
let xs: [int] = [2, 3]
let v: any = xs.as_reversed()
fn floats(values: &[float]) { values[0] = 0.5 }
fn ints(values: &[int]) { values[0] += 2 }
ints(&v)
assert(xs == [2, 5])
assert(try { floats(&v); false } except as e { e.contains("incompatible storage") })
let bad: any = "bad"
assert(try { v[0] = bad; false } except as e { e.contains("expected int") })
let table: Dict<str,int> = {"x": 1}
let numbers: any = table.as_values()
let entries: any = table.as_items()
ints(&numbers)
assert(try { entries[0] = ("x", bad); false } except as e { e.contains("expected int") })
assert(table["x"] == 3 && xs == [2, 5])
"#,
    );
}

#[test]
fn view_owners_and_bound_methods_are_traced_once_per_live_edge() {
    let mut vm = Interpreter::default();
    let Value::Instance(node) = execute(
        &mut vm,
        r#"
class Box {
    let data: any = []
    let view: any = []
    let action: any = ()
}
fn make() -> Box {
    let obj = Box()
    obj.data = [obj]
    obj.view = obj.data.as_reversed()
    obj.action = obj.view.reverse
    obj
}
make()
"#,
    )
    .unwrap() else {
        panic!("expected instance")
    };
    let weak = Rc::downgrade(&node);
    vm.collect_garbage();
    assert!(weak.upgrade().is_some());
    drop(node);
    vm.collect_garbage();
    assert_eq!(weak.strong_count(), 0);
}

#[test]
fn an_explicit_annotation_preserves_matching_nominal_and_dynamic_views() {
    checked(
        r#"
let some = [Some(1)]
let options: [Option<int>] = some.as_reversed()
options[0] = Some(2)
assert(some == [Some(2)])
class Label { let value = 1 }
let labels = {"train": Label()}
let v: [Label] = labels.as_values()
let new_label = Label()
v[0] = new_label
assert(labels["train"] == new_label)
let dynamic: [any] = [4, 8]
let ordered: [int] = dynamic.as_sorted()
ordered[0] = 9
assert(dynamic == [9, 8])
let nums: any = [[1]]
let widened: [[float]] = nums.as_reversed()
widened[0].push(1.5)
assert(nums[0] == [1] && widened[0][1] == 1.5)
"#,
    );
}

#[test]
fn repeating_a_nested_view_counts_the_values_and_string_bytes_it_will_copy() {
    reject("[[1, 2, 3].as_reversed()] * 250001", "limit");
    reject(
        r#"let x = {"id":"a" * 2000}; [x.as_items()] * 33555"#,
        "string bytes",
    );
}

#[test]
fn generic_reference_parameters_preserve_concrete_storage_and_forwarding() {
    checked(
        r#"
fn first<T>(xs: &[T]) -> T { xs[0] }
fn write<T>(xs: &[T], value: T) { xs[0] = value }
fn outer(xs: &[int]) -> int { write(xs, 11); first(xs) }
fn set<K, V>(table: &Dict<K,V>, key: K, value: V) { table[key] = value }
fn fixed_key<V>(table: &Dict<str,V>, value: V) { table["a"] = value }
fn replace<T>(xs: &[[T]], value: T) { xs[0][0] = value }
let xs = [3, 2, 1]
let view = xs.as_sorted()
write(&xs, 9)
assert(first(&xs) == 9 && xs == [9, 2, 1])
assert(outer(&view) == 11 && xs == [9, 2, 11])
let callback: fn(&[int]) -> int = first
assert(callback(&view) == 11)
let table = {"a": 2}
set(&table, "a", 4)
fixed_key(&table, 7)
assert(table["a"] == 7)
let values = table.as_values()
write(&values, 12)
assert(table["a"] == 12)
let rows = [[1, 2]]
replace(&rows, 9)
assert(rows == [[9, 2]])
let bad: any = "wrong"
assert(try { write(&xs, bad); false } except as e { e.contains("expected int") })
assert(xs == [9, 2, 11])
"#,
    );
}

#[test]
fn borrowing_a_tuple_preserves_nested_allocations_and_rejects_numeric_widening() {
    checked(
        r#"
fn fill<T>(x: &([T], int), value: T) { x[0][0] = value }
fn edit(x: &([int], Dict<str,int>)) {
    x[0][0] = 10
    x[1]["b"] = 20
}
fn widen(x: &([float], int)) { x[0][0] = 0.5 }
let t = ([1], 2)
fill(&t, 9)
assert(t == ([9], 2))
let both: any = ([1], {"a": 2})
edit(&both)
assert(both == ([10], {"a": 2, "b": 20}))
let dynamic: any = ([7], 2)
assert(try { widen(&dynamic); false } except as e { e.contains("incompatible storage") })
assert(dynamic == ([7], 2))
"#,
    );
}

#[test]
fn dynamic_reference_parameters_borrow_existing_storage_checks() {
    checked(
        r#"
fn read(xs: &[any]) -> any: xs[0]
fn set(xs: &[any], item: any) { xs[0] = item }
fn forward(xs: &[int]) { set(xs, 8) }
fn update(xs: &Dict<str,any>, item: any) { xs["n"] = item }
fn put(entries: &[(str,any)], item: any) { entries[0] = ("n", item) }
let xs: [int] = [1, 2]
let view: [any] = xs.as_reversed()
assert(read(&xs) == 1 && read(&view) == 2)
forward(&xs)
set(&view, 7)
assert(try { set(&view, "bad"); false } except as e { e.contains("expected int") })
assert(xs == [8, 7])
let counts: Dict<str,int> = {"n": 1}
let entries = counts.as_items()
update(&counts, 4)
assert(entries[0] == ("n", 4))
put(&entries, 6)
assert(try { update(&counts, "bad"); false } except as e { e.contains("expected int") })
assert(try { put(&entries, "bad"); false } except as e { e.contains("expected int") })
assert(counts["n"] == 6)
"#,
    );
}

#[test]
fn generic_reference_parameters_accept_untyped_dictionary_item_views() {
    checked(
        r#"
fn first<T>(xs: &[T]) -> T: xs[0]
fn set<T>(xs: &[T], item: T) { xs[0] = item }
fn change(entries: &[(any,int)]) { entries[0] = ("a", 4) }
let raw: any = {"a": 1}
let entries = raw.as_items()
assert(first(&entries) == ("a", 1))
set(&entries, ("a", 2))
assert(raw["a"] == 2)
let table: Dict<str,any> = {"a": 3}
let pairs = table.as_items()
change(&pairs)
let key: any = 1
assert(try { table[key] = 9; false } except as e { e.contains("expected str") })
assert(try { table["a"] = "bad"; false } except as e { e.contains("expected int") })
assert(table["a"] == 4)
"#,
    );
}

#[test]
fn generic_reads_can_be_followed_by_a_concrete_reference_without_detaching() {
    checked(
        r#"
fn reverse<T>(xs: &[T]) -> [T] { xs.as_reversed() }
fn first<T>(xs: &[T]) -> T { xs[0] }
fn set(xs: &[int]) { xs[0] = 8 }
fn get<K,V>(d: &Dict<K,V>, k: K) -> V { d[k] }
fn put(d: &Dict<str,int>) { d["a"] = 7 }
let xs: any = [1, 2]
assert(first(&xs) == 1)
let back: [int] = reverse(&xs)
back[0] = 9
set(&xs)
assert(xs == [8, 9])
let dynamic: any = {"a": 1}
assert(get(&dynamic, "a") == 1)
put(&dynamic)
assert(dynamic["a"] == 7)
let mixed: Dict<str,any> = {"a": 5}
let values: [int] = mixed.as_values()
values[0] = 6
assert(mixed["a"] == 6)
"#,
    );
}

#[test]
fn returned_references_specialize_only_after_validating_actual_storage() {
    checked(
        r#"
fn pair<T>(v: &(T,int)) -> &(T,int) { v }
fn option<T>(v: &Option<T>) -> &Option<T> { v }
fn indirect(x: & &int, n: int) { *(*x) = n }
let t = (1, 2)
let p: &(int,int) = pair(&t)
*p = (3,4)
assert(t == (3,4))
let label: Option<int> = Some(5)
let q: &Option<int> = option(&label)
*q = Some(8)
assert(label == Some(8))
let n = 1
let addr = &n
indirect(&addr, 7)
assert(n == 7)
"#,
    );
}

#[test]
fn checks_added_through_live_storage_are_enforced_when_children_are_used() {
    checked(
        r#"
fn wrong(n: int) -> any { "wrong" }
let functions: any = [wrong]
let v: [fn(int)->int] = functions.as_reversed()
assert(try { v[0](3); false } except as e { e.contains("expected int") })
let steps: any = {"q": iter(["wrong"])}
let iterators: [Iterator<int>] = steps.as_values()
assert(try { next(iterators[0]); false } except as e { e.contains("expected int") })
let n: any = 1
let addresses: any = [&n]
let typed: [&int] = addresses.as_reversed()
n = "bad"
assert(try { *typed[0]; false } except as e { e.contains("expected int") })
let raw: Dict<str,any> = {"x": 4}
let pairs: [(str,int)] = raw.as_items()
pairs[0] = ("x", 8)
assert(raw["x"] == 8)
let numbers: any = [Some(1)]
let converted: [Option<float>] = numbers.as_reversed()
assert(converted[0].unwrap_or(0.0) / 2 == 0.5)
converted[0] = Some(9.5)
assert(numbers[0] == Some(1))
"#,
    );
}
