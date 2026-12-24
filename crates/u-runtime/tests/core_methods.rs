//! Exercise both declaration-driven checking and dynamic dispatch.
use std::{any::Any, cell::RefCell, rc::Rc};
use u_runtime::{
    Interpreter, RuntimeError, Value,
    foreign::{CallArgs, CallbackContext, ForeignValue},
};

fn eval(vm: &mut Interpreter, src: &str) -> Result<Value, RuntimeError> {
    let program = u_syntax::parse("methods.u", src).unwrap_or_else(|e| panic!("{src}\n{e}"));
    vm.run(&program, "methods.u", src)
}

fn checked(src: &str) -> Value {
    let program = u_syntax::parse("methods.u", src).unwrap_or_else(|e| panic!("{src}\n{e}"));
    u_types::check(&program, "methods.u", src).unwrap_or_else(|e| panic!("{src}\n{e}"));
    Interpreter::default()
        .run(&program, "methods.u", src)
        .unwrap_or_else(|e| panic!("{src}\n{e}"))
}

#[test]
fn literal_string_operations_use_unicode_scalars_and_preserve_empty_fields() {
    checked(
        r#"
let parts: [str] = "🍎::pear::::".split("::")
assert(parts == ["🍎", "pear", "", ""])
assert("::".join(parts) == "🍎::pear::::")
assert("".split(",") == [""])
assert("/".join([]) == "")
assert(" \t　Été \n".strip().lower() == "été")
assert("straße".upper() == "STRASSE")
assert("İ".lower() == "i̇")
assert("ΟΣ".lower() == "ος")
assert("a🍎".replace("", "-") == "-a-🍎-")
assert("ababa".replace("aba", "x") == "xba")
let contains = "αβ😀".contains
assert(contains("β😀") && contains("") && !contains("Β"))
assert("🌿葉".startswith("🌿") && "🌿葉".endswith("葉"))
assert("".startswith("") && "".endswith(""))
"#,
    );
}

#[test]
fn splitlines_recognizes_crlf_and_all_unicode_line_boundaries() {
    checked(
        r#"
assert("".splitlines().isEmpty())
assert("\r\n".splitlines() == [""])
assert("\nα\r\n\rβ\n".splitlines() == ["", "α", "", "β"])
"#,
    );
    for separator in [
        '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
    ] {
        checked(&format!(
            "assert(\"a{separator}猫{separator}\".splitlines() == [\"a\", \"猫\"])"
        ));
    }
}

#[test]
fn rejected_arguments_are_diagnosed_even_when_values_are_dynamic() {
    for (src, message) in [
        (r#""a".split("")"#, "nonempty separator"),
        (r#"let x:any = 5; "a".split(x)"#, "expected str"),
        (r#"let x:any = false; "".replace("", x)"#, "expected str"),
        (r#"let x:any = [1]; ",".join(x)"#, "expected str at index 0"),
        (r#"let x:any = 7; "-".join(x)"#, "iterable"),
        (
            r#"let x:any = 7.5; "a".split(maxsplit:x)"#,
            "maxsplit must be an int",
        ),
        (r#""a".split(" ", sep:",")"#, "duplicate argument `sep`"),
        (r#""a".split(max:1)"#, "unknown named argument `max`"),
        (r#""a".split((),1,2)"#, "at most two arguments"),
        (r#"let x:any = [1,2]; x.extend(2)"#, "not iterable"),
        (
            r#"let x:[int] = [1]; let y:any = "s"; x.append(y)"#,
            "expected int",
        ),
        (
            r#"let x:[int] = [1]; let y:any = "s"; x.index(y)"#,
            "expected int",
        ),
        (r#"[1,2].index(3)"#, "value not found"),
        (r#"let x:any = {"a": 1}; x.items(2)"#, "expects 0 arguments"),
    ] {
        let error = eval(&mut Interpreter::default(), src).unwrap_err();
        assert!(error.message.contains(message), "{src}\n{error}");
    }
}

#[test]
fn checked_signatures_reject_wrong_argument_and_result_types() {
    for src in [
        r#""a".replace("a", 3)"#,
        r#""-".join([1])"#,
        r#""-".join(i for i in range(3))"#,
        r#""-".join(parts:["u"])"#,
        r#""-".join(("", 0))"#,
        r#""a".split(",", maxsplit:1.5)"#,
        r#""a".split("x", sep:",")"#,
        r#""a".split(false)"#,
        r#""a".split((),1,2)"#,
        r#""a".split(max:2)"#,
        r#"let f: fn([int])->str = "-".join"#,
        r#"let parts: [int] = "a".split(",")"#,
        r#"let values: [int] = []; values.extend(["x"])"#,
        r#"let values: [int] = []; values.append(false)"#,
        r#"let found: bool = [1,2].index(1)"#,
        r#"let ks: [int] = {"x": 1}.keys()"#,
        r#"let vs: [str] = {"x": 1}.values()"#,
        r#"let kv: [(int, str)] = {"x": 1}.items()"#,
    ] {
        let ast = u_syntax::parse("methods.u", src).unwrap();
        assert!(u_types::check(&ast, "methods.u", src).is_err(), "{src}");
    }
}

#[test]
fn append_and_extend_keep_references_but_reverse_invalidates_moved_slots() {
    checked(
        r#"
fn grow(xs: &[float]) {
    xs.append(3)
    xs.extend([4, 5])
}
let values: [[float]] = [[1.0, 2.0]]
let head = &values[0][0]
grow(&values[0])
*head = 9.0
assert(values[0] == [9.0, 2.0, 3.0, 4.0, 5.0])
assert(values[0][2] / 2 == 1.5)
values.extend(values)
values[1].reverse()
assert(values[1] == [5.0, 4.0, 3.0, 2.0, 9.0])
assert(*head == 9.0)
let one = [1]
let saved = &one[0]
one.reverse()
assert(*saved == 1)
"#,
    );
    let error = eval(
        &mut Interpreter::default(),
        "let a=[1,2]; let slot=&a[-1]; a.reverse(); a.reverse(); *slot",
    )
    .unwrap_err();
    assert!(error.message.contains("invalidated"), "{error}");
}

#[test]
fn failed_extend_is_atomic_through_bound_methods_and_nested_typed_cells() {
    let mut vm = Interpreter::default();
    let source = r#"
let table: Dict<str, [int]> = {"a": [1]}
let row = &table["a"]
let add = row.extend
let batch: any = [2, 3, "bad"]
add(batch)
"#;
    let error = eval(&mut vm, source).unwrap_err();
    assert!(error.message.contains("expected int"), "{error}");
    assert_eq!(eval(&mut vm, r#"table["a"]"#).unwrap().to_string(), "[1]");
}

#[test]
fn index_uses_the_first_equal_item_from_a_snapshot_even_during_mutation() {
    checked(
        r#"
let on_compare: any = || ()
class Label {
    let id = 0
    fn init(id: int) { self.id = id }
}
impl Eq for Label {
    fn eq(other: Label) -> bool {
        on_compare()
        self.id == other.id
    }
}
let labels = [Label(1), Label(2), Label(2)]
on_compare = || labels.clear()
assert(labels.index(Label(2)) == 1)
assert(labels.isEmpty())
"#,
    );
}

#[test]
fn dictionary_methods_return_detached_arrays_in_insertion_order() {
    checked(
        r#"
let table: Dict<str, [int]> = {"z": [1], "a": [2]}
table.insert("z", [3])
let keys: [str] = table.keys()
let values: [[int]] = table.values()
let pairs: [(str, [int])] = table.items()
table["z"].append(4)
values[0].append(5)
table.remove("z")
table.insert("z", [6])
assert(keys == ["z", "a"])
assert(values == [[3, 5], [2]])
assert(pairs == [("z", [3]), ("a", [2])])
assert(table.items() == [("a", [2]), ("z", [6])])
assert({true: 2, false: 3}.keys() == [true, false])
assert({-2: "x", 0: "y"}.values() == ["x", "y"])
let empty: Dict<int, str> = {}
assert(empty.keys().isEmpty() && empty.values().isEmpty() && empty.items().isEmpty())
"#,
    );
}

// Checking an &int can call a host getter. Have that getter reenter U and
// append to the very array being extended, then fail on the second element.
#[derive(Default)]
struct Getter(RefCell<Option<(CallbackContext, Value)>>);

impl ForeignValue for Getter {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        "getter".into()
    }
    fn get_member(&self, name: &str) -> Result<Value, String> {
        let (context, callback) = self.0.borrow().clone().unwrap();
        context.call_value(callback, CallArgs::default())?;
        Ok(if name == "valid" {
            Value::Int(9)
        } else {
            Value::Unit
        })
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        Err("read only".into())
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        Err("missing context".into())
    }
    fn call_with_context(
        &self,
        args: CallArgs,
        context: &CallbackContext,
    ) -> Result<Value, String> {
        self.0
            .replace(Some((context.clone(), args.positional[0].clone())));
        Ok(Value::Unit)
    }
}

#[test]
fn extend_releases_storage_while_checking_reference_elements() {
    let mut vm = Interpreter::default();
    vm.set_foreign_module_loader(|_| Ok(Value::Foreign(Rc::new(Getter::default()))));
    let source = r#"
use getter
let x = 7
let output: [&int] = []
getter(|| output.append(&x))
output.extend([&getter.valid, &getter.invalid])
"#;
    let error = eval(&mut vm, source).unwrap_err();
    assert!(error.message.contains("expected int"), "{error}");
    assert_eq!(
        eval(&mut vm, "[*v for v in output]").unwrap().to_string(),
        "[7, 7]"
    );
}

#[test]
fn whitespace_limits_and_explicit_separators_keep_the_correct_tail() {
    checked(
        r#"
let empty: [str] = []
assert("".split() == empty)
assert("  \t \n".split(maxsplit:0) == empty)
assert(" \t  λ  猫  β  ".split() == ["λ", "猫", "β"])
assert("  left  tail   ".split(maxsplit:0) == ["left  tail   "])
assert("  left  tail   ".split((),1) == ["left","tail   "])
assert("  left  tail   ".split((),2) == ["left","tail"])
assert("  left  tail   ".split(maxsplit:-1) == ["left","tail"])
assert("🌊🌊a🌊b".split("🌊",2) == ["","","a🌊b"])
assert("a:b:".split(sep:":", maxsplit:0) == ["a:b:"])
assert("a:b:".split(maxsplit:2,sep:":") == ["a","b",""])
let split = "  a\tb c ".split
let words: fn()->[str] = split
let limited: fn(str,int)->[str] = split
assert(words() == ["a","b","c"])
assert(limited(" ",1) == ["", " a\tb c "])
assert(split(...[()], ...:{"maxsplit":1}) == ["a","b c "])
"#,
    );
    for c in [
        '\u{1c}', '\u{1f}', '\u{85}', '\u{a0}', '\u{2002}', '\u{2028}', '\u{3000}',
    ] {
        checked(&format!("assert(\"a{c}b\".split() == [\"a\",\"b\"])"));
    }
}

#[test]
fn join_accepts_text_streams_and_stops_at_first_non_string() {
    checked(
        r#"
assert(".".join("猫λ🍎") == "猫.λ.🍎")
assert("|".join(("a", "", "c")) == "a||c")
assert(" ".join(iter(["x", "y"])) == "x y")
let join: fn(Iterator<str>)->str = "-".join
let start = iter(["green", "blue"])
assert(join(start) == "green-blue")
assert(start.next() == None)
let seen: [str] = []
fn record(s:str)->str { seen.push(s); s.upper() }
assert("_".join(record(x) for x in ["a","b","","c"]) == "A_B__C")
assert(seen == ["a","b","","c"])
"#,
    );
    let mut vm = Interpreter::default();
    let error = eval(
        &mut vm,
        r#"let stream = iter(["good",1,"end"]); " ".join(stream)"#,
    )
    .unwrap_err();
    assert!(error.message.contains("expected str at index 1"), "{error}");
    assert_eq!(
        eval(&mut vm, "stream.next()").unwrap().to_string(),
        "Some(end)"
    );
}
