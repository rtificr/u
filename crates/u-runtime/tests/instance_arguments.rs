//! Calls isolate ordinary U instances. References and method receivers stay live.
use std::collections::HashMap;
use u_runtime::{Engine, Interpreter};

#[path = "instance_arguments/dispatch.rs"]
mod dispatch;

fn check(source: &str, expected: &str) {
    const FILE: &str = "instance-arguments.u";
    let ast = u_syntax::parse(FILE, source).unwrap_or_else(|e| panic!("{e}\n{source}"));
    let analysis = u_types::analyze(&ast, FILE, source, &[], &HashMap::new());
    assert!(
        analysis.errors.is_empty(),
        "{:?}\n{source}",
        analysis.errors
    );
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_expression_types(HashMap::from([(FILE.into(), analysis.expr_types.clone())]));
        vm.set_argument_types(HashMap::from([(
            FILE.into(),
            analysis.argument_types.clone(),
        )]));
        vm.set_call_contracts(HashMap::from([(
            FILE.into(),
            analysis.call_contracts.clone(),
        )]));
        let result = vm
            .run(&ast, FILE, source)
            .unwrap_or_else(|e| panic!("{engine:?}: {e}\n{source}"));
        assert_eq!(result.to_string(), expected, "{engine:?}\n{source}");
    }
}

#[test]
fn value_parameters_isolate_ordinary_instances_while_aliases_and_references_stay_live() {
    check(
        r#"
class Box {
    let n = 1
    fn bump() -> int { self.n++; self.n }
}
fn edit(box: any) -> int { box.n += 10; box.n }
fn increment(box: &Box) { box.n++ }
let box = Box()
let alias = box
alias.n = 3
let local = edit(box)
let after_value = box.n
let shared = edit(&box)
increment(&box)
let current = box.bump()
(local, after_value, shared, current, alias.n, alias == box)
"#,
        "(13, 3, 13, 15, 15, true)",
    );
}

#[test]
fn a_single_argument_preserves_shared_nodes_and_cycles_without_rerunning_initializers() {
    check(
        r#"
let seeds = 0
let calls = 0
fn seed() -> int { seeds++; seeds }
class Node {
    let id = seed()
    let next: any = ()
    let rows = {"x": [1]}
    fn init() { calls++ }
}
let a = Node()
let b = Node()
a.next = b
b.next = a
fn edit(graph: (Node, dict<str, [Node]>)) -> int {
    let head = graph[0]
    let path = graph[1]["path"]
    assert(head != a && path[1] != b)
    assert(head == path[0] && head.next == path[1] && path[1].next == head)
    head.rows["x"].push(7)
    path[1].id += 10
    assert(path[0].rows["x"] == [1, 7])
    head.next.id
}
let seen = edit((a, {"path": [a, b]}))
(seen, a.rows["x"], b.id, seeds, calls)
"#,
        "(12, [1], 2, 2, 2)",
    );
}

#[test]
fn enum_payloads_are_isolated_at_construction_and_at_the_next_call() {
    check(
        r#"
class Node { let n = 1 }
enum Packet { Rows(dict<str, [Node]>) }
fn edit(packet: Packet) -> int {
    let nodes = match packet { Rows(table): table["x"] }
    nodes[0].n = 8
    nodes[1].n
}
let node = Node()
let packet = Rows({"x": [node, node]})
node.n = 4
let seen = edit(packet)
let stored = match packet { Rows(table): table["x"][0] }
(seen, stored.n, node.n)
"#,
        "(8, 1, 4)",
    );
}

#[test]
fn each_parameter_is_copied_before_later_arguments_or_defaults_run() {
    check(
        r#"
class Box { let n = 1 }
let box = Box()
fn advance() -> int { box.n++; box.n }
fn observe(left: Box, right: Box = left, mark: int = advance()) -> (int, int, int) {
    left.n += 10
    (left.n, right.n, mark)
}
let direct = observe(box, box, advance())
let named = observe(right: box, mark: advance(), left: box)
let defaults = observe(box)
(direct, named, defaults, box.n)
"#,
        "((11, 1, 2), (13, 2, 3), (13, 3, 4), 4)",
    );
}

#[test]
fn spread_values_get_separate_copies_and_spread_references_stay_live() {
    check(
        r#"
class Box { let n = 1 }
fn change(*items: Box, **extra: Box) -> (int, int, int) {
    items[0].n += 10
    extra["other"].n += 20
    (items[0].n, items[1].n, extra["other"].n)
}
fn update(slot: &Box) { slot.n = 5 }
let box = Box()
let result = change(...[box, box], ...:{"other": box})
let before = box.n
update(...(&box,))
(result, before, box.n)
"#,
        "((11, 1, 21), 1, 5)",
    );
}

#[test]
fn constructors_saved_methods_and_typed_callbacks_copy_inputs_and_keep_self() {
    check(
        r#"
class Box { let n = 1 }
class Counter {
    let total = 0
    fn init(input: Box) { input.n++; self.total = input.n }
    fn add(input: Box) -> int {
        input.n += 5
        self.total += input.n
        self.total
    }
    fn write(output: &Box) { output.n = self.total }
}
let box = Box()
let counter = Counter(box)
let add = counter.add
let callback: fn(Box) -> int = add
let write: fn(&Box) -> () = counter.write
let first = add(box)
let second = callback(box)
let before = box.n
write(&box)
(first, second, counter.total, before, box.n)
"#,
        "(8, 14, 14, 1, 14)",
    );
}

#[test]
fn generic_arguments_preserve_instance_field_contracts_and_reference_types() {
    check(
        r#"
let empty: any = ()
class Box<T> {
    let item: T = empty
    fn init(item: T) { self.item = item }
    fn get() -> T: self.item
}
fn identity<T>(input: T) -> T: input
let box: Box<int> = Box(2)
let local = identity(box)
let live = identity(&box)
local.item = 3
live.item = 4
let bad: any = "wrong"
let rejected = try { local.item = bad; false } except as e { e.contains("expected int") }
(local.get(), box.get(), rejected)
"#,
        "(3, 4, true)",
    );
}

#[test]
fn generators_capture_value_arguments_at_creation_and_observe_live_references() {
    check(
        r#"
class Box { let n = 1 }
fn* watch(local: Box, live: &Box) -> Iterator<int> {
    local.n += 10
    yield local.n
    live.n += 20
    yield live.n
}
let box = Box()
let cursor = watch(box, &box)
box.n = 7
let first = next(cursor)
let between = box.n
let second = next(cursor)
(first, between, second, box.n)
"#,
        "(11, 7, 27, 27)",
    );
}

#[test]
fn native_calls_copy_class_arguments_but_shallow_results_keep_the_original_children() {
    check(
        r#"
class Box { let n = 1 }
let box = Box()
let shallow = [box].to_reversed()
let rows: [Box] = []
let table: dict<str, Box> = {}
rows.push(box)
let append = rows.push
append(box)
table.insert("first", box)
box.n = 2
rows[0].n = 7
(shallow[0].n, rows[0].n, rows[1].n, table["first"].n, box.n)
"#,
        "(2, 7, 1, 1, 2)",
    );
}

#[test]
fn the_same_object_can_be_the_live_receiver_and_a_separate_value_argument() {
    check(
        r#"
class Box {
    let n = 2
    fn mix(other: Box) -> int {
        self.n += 3
        other.n += 7
        other.n
    }
}
let box = Box()
let first = box.mix(box)
let saved = box.mix
let second = saved(box)
(first, second, box.n)
"#,
        "(9, 12, 8)",
    );
}

#[test]
fn query_identity_is_separate_from_stored_arguments_and_callback_parameters() {
    check(
        r#"
class Row { let score = 1 }
let row = Row()
let rows = [row]
fn score(value: Row) -> int { value.score++; value.score }
fn keep(value: Row) -> bool { value.score += 10; true }
assert(row in rows && rows.contains(row) && rows.index_of(row) == 0)
assert(rows.find_index(row) == Some(0))
let selected = max(rows, key: score)
let filtered = collect(filter(keep, rows))
let seen = collect(map(score, rows))
let ordered = rows.as_sorted(key: score)
assert(selected == row && filtered[0] == row && ordered[0] == row && seen == [2])
let stored: [Row] = []
let live: [Row] = []
let items: Dict<str,Row> = {}
let streamed: Dict<str,Row> = {}
stored.extend([row])
live.extend(iter([row]))
items.update([("a",row)])
streamed.update(iter([("a",row)]))
row.score += 6
(stored[0].score, live[0].score, items["a"].score, streamed["a"].score, row.score)
"#,
        "(1, 1, 1, 1, 7)",
    );
}

#[test]
fn each_yield_is_captured_before_the_next_one_changes_the_original() {
    check(
        r#"
class Row { let score = 0 }
let row = Row()
fn* batch() -> Iterator<Row> {
    row.score = 10
    yield row
    row.score = 20
    yield row
    row.score = 30
}
fn read(a: Row, b: Row) -> (int,int) { (a.score, b.score) }
let seen = read(...batch())
let rows: [Row] = []
rows.extend(batch())
(seen, rows[0].score, rows[1].score, row.score)
"#,
        "((10, 20), 10, 20, 30)",
    );
}

#[test]
fn stateful_protocols_and_explicit_field_references_still_target_their_owners() {
    check(
        r#"
class Step { let n = 0 }
impl Iterator<int> for Step { fn next() -> Option<int>: Some(self.n++) }
class Callback { let n = 0 }
impl fn() -> int for Callback { self.n++ }
let cursor = Step()
let callback = Callback()
let number = 0
class Job {
    let runs = 1
    let shared = &number
    let action = callback
    let steps = cursor
}
fn run(job: Job) {
    job.runs++
    *job.shared = 8
    assert(job.action() == 0 && job.steps.next() == Some(0))
}
let original = Job()
run(original)
(original.runs, number, callback(), cursor.next())
"#,
        "(1, 8, 1, Some(1))",
    );
}

#[test]
fn narrowing_a_private_parameter_preserves_links_back_to_its_collection() {
    check(
        r#"
class Entry {
    let data: any = []
    let index: any = {}
    let n = 1
}
fn edit(rows: [Entry]) -> int {
    let next = Entry()
    next.n = 2
    rows[0].data[0] = next
    rows[0].n
}
fn change(by_key: Dict<str,Entry>) -> int {
    let next = Entry()
    next.n = 3
    by_key["x"].index["x"] = next
    by_key["x"].n
}
let item = Entry()
item.data = [item]
item.index = {"x": item}
(edit(item.data), change(item.index), item.data[0].n, item.index["x"].n)
"#,
        "(2, 3, 1, 1)",
    );
}

#[test]
fn map_captures_each_argument_before_pulling_the_next_cursor() {
    check(
        r#"
class Row { let value = 1 }
let shared = Row()
fn* change() -> Iterator<Row> {
    shared.value = 2
    yield shared
}
fn compare(a: Row, b: Row) -> (int,int) {
    let result = (a.value,b.value)
    a.value = 12
    b.value = 13
    result
}
let result = collect(map(compare, [shared], change()))
let pair: any = iter(("a", shared))
let table: Dict<str,Row> = {}
table.update([pair, ("b", shared)])
shared.value = 8
(result, table["a"].value, table["b"].value)
"#,
        "([(1, 2)], 2, 2)",
    );
}
