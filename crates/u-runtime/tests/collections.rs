#[path = "collections/naming.rs"]
mod naming;
#[path = "collections/queries.rs"]
mod queries;
#[path = "collections/sequences.rs"]
mod sequences;
#[path = "collections/views.rs"]
mod views;

use u_runtime::{Interpreter, RuntimeError, Value};
fn execute(vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
    let program = u_syntax::parse("collection.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    vm.run(&program, "collection.u", text)
}
fn run(text: &str) -> String {
    execute(&mut Interpreter::default(), text)
        .unwrap_or_else(|e| panic!("{text}\n{e}"))
        .to_string()
}
fn reject(text: &str, message: &str) {
    let error = execute(&mut Interpreter::default(), text).unwrap_err();
    assert!(error.message.contains(message), "{text}\n{error}");
}
#[test]
fn bounds_errors_point_at_index_and_leave_storage_unchanged() {
    let mut vm = Interpreter::default();
    execute(&mut vm, "let a = []").unwrap();
    for (size, call, index) in [
        (0, "a.insert(-1, 9)", "-1"),
        (0, "a.insert(1, 9)", "1"),
        (0, "a.remove(0)", "0"),
        (0, "a.remove(-1)", "-1"),
        (0, "a.remove(1)", "1"),
        (0, "a.insert(0, 9)", ""),
        (1, "a.remove(1)", "1"),
        (1, "a.insert(2, 9)", "2"),
        (1, "a[1]", "1"),
        (1, "a[1] = 3", "1"),
        (1, "a.insert(1, 10)", ""),
    ] {
        assert_eq!(
            execute(&mut vm, "a.len()").unwrap().to_string(),
            size.to_string()
        );
        let result = execute(&mut vm, call);
        if index.is_empty() {
            result.unwrap();
            continue;
        }
        let error = result.unwrap_err();
        assert_eq!(error.src.name(), "collection.u");
        assert_eq!(
            &call[error.span.offset()..][..error.span.len()],
            index,
            "{call}"
        );
    }
    assert_eq!(execute(&mut vm, "a").unwrap().to_string(), "[9, 10]");
}

#[test]
fn option_methods_distinguish_present_unit_from_absence() {
    assert_eq!(
        run(r#"
let a=[()]
let d={"key": ()}
(a.popOption(),a.popOption(),a.pop(),a.removeOption(0),d.getOption("key"),d.getOption("absent"),d.removeOption("key"),d.removeOption("key"),d.get("key"),d.remove("key"))
"#),
        "(Some(()), None, (), None, Some(()), None, Some(()), None, (), ())"
    );
    assert_eq!(
        run("let a=[3,4]\n(a.removeOption(1).isSome(),a.removeOption(4).isNone(),a)"),
        "(true, true, [3])"
    );
    for text in [
        "let a:[int]=[]\nlet x:int=a.pop()",
        "let d={\"k\":1}\nlet x:int=d.get(\"other\")",
        "let d={\"k\":1}\nlet x:int=d.remove(\"other\")",
    ] {
        reject(text, "expected int");
    }
}

#[test]
fn bound_methods_keep_the_original_receiver_and_places_are_evaluated_once() {
    assert_eq!(
        run(r#"
class Grid { let rows = [[1], [2]] }
let n = 0
fn choose() -> int { n++ }
let grid = Grid()
grid.rows[choose()].push(9)
let before = (n, grid.rows)
grid.rows[0][0] = 7
let item = &grid.rows[1][0]
*item = 8
let a = [4]
let append = a.push
let read = a.pop
a = [5]
append(6)
(before,grid.rows,a,read(),read())
"#),
        "((1, [[1, 9], [2]]), [[7, 9], [8]], [5], 6, 4)"
    );
    assert_eq!(
        run("let a=[1]\nlet ref=&a\nref.push(2)\n(ref[0],a,[1,2].len(),[9].pop())"),
        "(1, [1, 2], 2, 9)"
    );
    reject("let a=[1]\na.typo", "unknown member");
    reject("let a=[1]\na.push(value: 2)", "named arguments");
}

#[test]
fn edit_invalidation_is_local_and_permanent() {
    for text in [
        "let a=[1,2]\nlet item=&a[0]\na.remove(0)\n*item",
        "let a=[1]\nlet item=&a[0]\na.insert(0,2)\n*item = 3",
        "let a=[1]\nlet item=&a[0]\na.pop()\na.push(2)\n*item",
        "let a=[1]\nlet item=&a[0]\na.clear()\n*item",
        "let d={\"key\":1}\nlet item=&d[\"key\"]\nd.remove(\"key\")\nd[\"key\"]=2\n*item",
        "let a=[1,2]\na[0] = a.remove(0)",
    ] {
        reject(text, "invalidated");
    }
    assert_eq!(
        run(r#"
const a = [1,2]
let first = &a[0]
a.insert(1, 9)
a.remove(2)
a.push(3)
*first = 5
let d={"kept":1, "removed":0}
let r=&d["kept"]
d.remove("removed")
d.insert("kept", 7)
(a,*r)
"#),
        "([5, 9, 3], 7)"
    );
    reject(
        "let d = {}\nlet r=&d[\"missing\"]",
        "missing dictionary key",
    );
}

#[test]
fn tuple_dictionary_array_and_unicode_indexing_support_read_only_slices() {
    assert_eq!(
        run(r#"
let a = [0,1,2,3,4]
let text = "🍏Aá"
let t = (2,3,4)
(a[1:4],a[::2],a[::-1],a[-4:-1:2],a[99:101],a[::-9223372036854775808],text[0],text[::-1],text.len(),len(text),text.isEmpty(),t[1],t[1:],a+[5])
"#),
        "([1, 2, 3], [0, 2, 4], [4, 3, 2, 1, 0], [1, 3], [], [4], 🍏, áA🍏, 3, 3, false, 3, (3, 4), [0, 1, 2, 3, 4, 5])"
    );
    assert_eq!(
        run(r#"
let out = ""
for ch in "C🐱".iter() { out = out + ch }
let total = 0
for pair in {"x":1, "y":2} { out = out + pair[0]; total = total + pair[1] }
(out,total)
"#),
        "(C🐱xy, 3)"
    );
    reject("[1,2][::0]", "zero");
    reject("let a=(1,2)\na[0]=3", "index assignment");
    reject("let a=\"x\"\na[0]=\"y\"", "index assignment");
    reject("let a=[1]\na[-2]", "array index out of bounds");
}

#[test]
fn native_iterators_are_lazy_snapshots_with_real_option_values() {
    assert_eq!(
        run(r#"
fn first(items: Iterator<int>) -> int { for item in items { return item }; 0 }
let it=range(1,9223372036854775807)
let a=[[1]]
let saved=a.iter()
a[0].push(9)
let empty=range(1,1)
(first(it),it.next(),saved.next(),saved.next().isNone(),it.next().isSome(),empty.next().isNone(),isNone(empty.next()))
"#),
        "(1, Some(2), Some([1]), true, true, true, true)"
    );
}

#[test]
fn explicit_user_iterator_and_iterable_protocols_share_for_semantics() {
    assert_eq!(
        run(r#"
class Counter { let n = 0 }
impl Iterator<int> for Counter {
    fn next() -> Option<int> {
        self.n++
        if self.n < 4: Some(self.n) else: None
    }
}
class Sequence {}
impl Iterable<int> for Sequence {
    fn iter() -> Iterator<int>: Counter()
}
let sum=0
let c=Counter()
for i in c { sum = sum+i }
for i in Sequence() { sum = sum+i }
(sum,c.next().isNone())
"#),
        "(12, true)"
    );
    reject(
        "class Bad { fn next() -> Option<int>: None }\nfor item in Bad() { item }",
        "not iterable",
    );
    reject(
        "class Bad {}\nimpl Iterator for Bad { fn next() -> int: 1 }\nfor x in Bad() { x }",
        "signature",
    );
}

#[test]
fn structural_equality_and_membership_share_user_defined_eq() {
    assert_eq!(
        run(r#"
class Score { let n=0; fn init(n: int){self.n=n} }
impl Eq for Score { fn eq(other:Score)->bool: self.n == other.n }
class Identity {}
let a=Identity()
let b=a
let one=Score(1)
(None == None, Some([1])==Some([1]), [1,2]==[1,2], {"a":1,"b":2}=={"b":2,"a":1}, (1,2)==(1,2), [Some(1)].contains(Some(1)), [one].contains(Score(1)), [one] != [Score(2)], a == b, a == Identity())
"#),
        "(true, true, true, true, true, true, true, true, true, false)"
    );
}
