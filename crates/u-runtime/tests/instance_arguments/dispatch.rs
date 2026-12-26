//! Real method dispatch, qualified calls and receiver-first free calls.
use super::check;
use u_runtime::Interpreter;

#[test]
fn qualified_enum_cases_work_in_patterns_and_in_suspended_match_arms() {
    check(
        r#"
enum Sample { Data(int), Empty }
fn* values(samples: [Sample]) -> Iterator<int> {
    for sample in samples {
        match sample {
            Sample::Data(x) { yield x }
            Sample::Empty { yield 0 }
        }
    }
}
let input = [Sample::Data(4), Sample::Empty, Sample.Data(3)]
let fallback: Option<int> = Option::None
let offset = match fallback { Option::Some(n): n; Option::None: 2 }
(values(input).collect(), offset)
"#,
        "([4, 0, 3], 2)",
    );
}

#[test]
fn qualified_mutation_requires_a_reference_in_direct_and_stored_calls() {
    check(
        r#"
class Row {
    let n = 1
    fn add(delta: int = 1) -> int { self.n += delta; self.n }
}
let row = Row()
let first = Row::add(row)
let live = Row::add(&row, delta: 2)
let added = [Row::add]
let callback: fn(&Row, int) -> int = Row::add
let another = added[0](&row)
let last = callback(&row, 5)
(first, live, another, last, row.n)
"#,
        "(2, 3, 4, 9, 9)",
    );
}

#[test]
fn size_callbacks_only_borrow_the_receiver_for_builtin_queries() {
    check(
        r#"
class Window {
    let slots = [1, 2]
    fn len() -> int { self.slots.push(3); self.slots.len() }
}
let w = Window()
let size = Window::len
assert(size(w) == 3)
assert(w.slots.len() == 2)
let sizes = [[1, 2], [3], []].iter().map(Array::len).collect()
let empty = [{"a": 1}, {}].iter().map(Dict::isEmpty).collect()
assert(Array::len(w.slots.asReversed()) == 2)
(sizes, empty, str::len("αβ"))
"#,
        "([2, 1, 0], [false, true], 2)",
    );
}

#[test]
fn native_qualified_methods_follow_storage_and_callback_contracts() {
    check(
        r#"
let names = ["three", "a", "two"]
let sortNames = Array::sort
sortNames(names, key: str::len)
assert(names[0] == "three")
sortNames(&names, key: str::len)
let ordered = Array::asReversed(&names)
ordered[1] = "pen"
Array::push(&names, "books")
let sizes = names.iter().map(str::len).collect()
let table = {"small": names[0]}
let first = Dict::getOr(table, "small", "none")
(sizes, names[1], str::toUppercase(first))
"#,
        "([1, 3, 5, 5], pen, A)",
    );
}

#[test]
fn receiver_chains_keep_user_functions_and_declared_members_distinct() {
    check(
        r#"
fn suffix(text: str, *, end: str = "!") -> str: text + end
fn label(x: any) -> int: 20
fn increment(n: int, step: int) -> int: n + step
class Item { fn label() -> str: "pen" }
let decorate = suffix
let words = Item().label().decorate(end: "s").toUppercase()
let total = [1, 2, 3, 4].iter()
    .filter(predicate: |n| n > 1)
    .map(function: |n| n.increment(1))
    .sum()
let pairs = [1, 2].map(|a, b| a + b, [3, 4], strict: true).batched(2).collect()
(words, total, pairs)
"#,
        "(PENS, 12, [[4, 6]])",
    );
}

#[test]
fn free_calls_evaluate_a_single_receiver_before_sibling_arguments() {
    check(
        r#"
let calls = 0
let data = [2]
fn source() -> [int] { calls++; data }
fn change() -> int { data[0] = 9; 1 }
fn read(values: [int], delta: int) -> int: values[0] + delta
fn write(values: &[int]) { values[0] += 10 }
let before = source().read(change())
(&data).write()
(calls, before, data)
"#,
        "(1, 3, [19])",
    );
}

#[test]
fn interfaces_use_the_captured_declaration_and_qualified_enums_keep_their_receiver() {
    check(
        r#"
interface Score<T> { fn score() -> T }
class Model { let n = 7 }
impl Score<int> for Model { fn score() -> int: self.n }
let model = Model()
let score = Score::score
let option = Option::Some(score(&model))
let empty: Option<int> = Option::None
let lengths = ["xy", "a"].map(str::len).collect()
(Option::unwrapOr(option, 0), empty.isNone(), lengths, int::floorDiv(5, 2))
"#,
        "(7, true, [2, 1], 2)",
    );
}

#[test]
fn qualified_calls_validate_the_owner_even_without_the_checker() {
    for source in [
        "class A {fn f() {}}; class B {fn f() {}}; A::f(B())",
        "interface Get { fn get() -> int }; class B { fn get() -> int: 1 }; Get::get(B())",
        "Array::len(\"abc\")",
        "str::len()",
        "class A {fn f() {}}; A::f(self: A())",
    ] {
        let ast = u_syntax::parse("runtime.u", source).unwrap();
        let error = Interpreter::default()
            .run(&ast, "runtime.u", source)
            .unwrap_err();
        assert!(error.message.contains("receiver"), "{error}\n{source}");
    }
}

#[test]
fn historical_names_are_scoped_to_their_own_standard_types() {
    check(
        r#"
class Row {
    fn is_empty() -> int: 3
    fn isEmpty() -> int: 4
}
let r = Row()
let xs = [r.is_empty(), r.isEmpty()]
let result = xs.get_option(1).unwrap_or(-1)
(result, xs.getOption(0).unwrapOr(-1), all_of([true]) && anyOf([false, true]))
"#,
        "(4, 3, true)",
    );
}

#[test]
fn identity_queries_and_dynamic_equality_keep_the_original_elements() {
    check(
        r#"
class Row {}
let row = Row()
let items = [row]
assert(Array::contains(&items, row))
assert(Array::indexOf(items, row) == 0)
assert(Array::findIndex(&items, Row()) == None)
assert(any::eq(items, items))
assert(!any::eq(row, Row()))
assert(any::eq(2, 2))
assert(!any::eq(2, 3))
items.len()
"#,
        "1",
    );
}

#[test]
fn operator_and_iterator_interfaces_dispatch_on_native_types() {
    check(
        r#"
let numbers = Iterable::iter([1, 2])
assert(Iterator::next(numbers) == Some(1))
assert(Iterator::next(numbers) == Some(2))
assert(Iterator::next(numbers) == None)
let pair = Iterable::iter((3, 4))
assert(pair.iter().collect() == [3, 4])
assert(Eq::eq("a", "a"))
Add::add(4, 5)
"#,
        "9",
    );
}

#[test]
fn base_qualification_selects_the_declared_implementation() {
    check(
        r#"
class Base {
    let n = 0
    fn advance(step: int = 1) { self.n += step }
}
class Double: Base {
    fn advance(step: int = 1) { self.n += step * 2 }
}
let x = Double()
Base::advance(&x)
assert(x.n == 1)
Double::advance(&x)
assert(x.n == 3)
x.advance()
x.n
"#,
        "5",
    );
}
