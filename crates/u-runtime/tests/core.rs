//! Keep the runtime inventory and the documented core surface in step.
use u_runtime::Interpreter;
use u_syntax::Stmt;

fn run(source: &str) {
    let program =
        u_syntax::parse("core-test.u", source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    u_types::check(&program, "core-test.u", source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    Interpreter::default()
        .run(&program, "core-test.u", source)
        .unwrap_or_else(|e| panic!("{source}\n{e}"));
}

#[test]
fn string_order_matches_unicode_scalars_and_sorted() {
    run(r#"
let words = ["🧪", "β", "é", "é", "aa", "a", "", "Z", "a"]
assert(sorted(words) == ["", "Z", "a", "a", "aa", "é", "é", "β", "🧪"])
assert("" < "Z" < "a" <= "a" < "aa" < "é" < "é" < "β" < "🧪")
assert("🧪" > "β" > "é" >= "é" > "é" > "aa" > "a" > "")
assert(!("same" < "same"))
assert(!("abc" > "abcd"))
let middle: any = "α"
assert("z" < middle <= "β")
"#);
    for (source, expected) in [
        (r#"let x:any=42; "a" < x"#, "invalid operands for Ord"),
        (r#"let x:any=42; x >= "a""#, "invalid operands for Ord"),
        (r#"let x:any=42; "a".lt(x)"#, "expected str, found int"),
    ] {
        let p = u_syntax::parse("str.u", source).unwrap();
        u_types::check(&p, "str.u", source).unwrap();
        let error = Interpreter::default().run(&p, "str.u", source).unwrap_err();
        assert!(error.message.contains(expected), "{source}: {error}");
    }
}

#[test]
fn every_core_helper_has_a_checked_executable_example_and_a_documented_name() {
    let mut examples = String::from(
        r#"
print("core")
assert(true)
assert(len((1,2)) == 2)
assert(range(1,2).next() == Some(1))
assert(iter([5,6]).next() == Some(5))
assert(next(range(0), 7) == 7)
assert(collect(map(int, filter((), ["3","","0"]))) == [3,0])
assert(collect(iter(|| 1, 1)) == [])
assert(enumerate(["x"], start: 3).next() == Some((3,"x")))
assert(collect(batched(range(3), 2)) == [[0,1],[2]])
assert(zip(range(2),[4,5]).next() == Some((0,4)))
assert(collect(range(3)) == [0,1,2])
assert(sorted([2,1], reverse: true) == [2,1])
assert(collect(reversed([2,1])) == [1,2])
assert(sum(range(3), start: 0.5) == 3.5)
assert(min([4,2,7]) == 2)
assert(max([4,2,7]) == 7)
assert(any_of([false,true]))
assert(all_of([true,true]))

fn plus(n:int) -> int: n + 1
fn fallback() -> Option<int>: Some(9)
fn transform(n:int) -> Result<int,str>: Ok(n + 1)
fn message(s:str) -> str: s + "!"
let option: Option<int> = Some(1)
let absent: Option<int> = None
assert(option.isSome())
assert(absent.isNone())
assert(option.map(plus) == Some(2))
assert(absent.orElse(fallback) == Some(9))
assert(isSome(option))
assert(isNone(absent))
assert(optionOr(absent, 42) == 42)
assert(option.is_some() && absent.is_none())
assert(option.and_then(|x| Some(x + 1)) == Some(2))
assert(absent.or_else(fallback) == Some(9))
assert(option.unwrap_or(42) == 1)
assert(absent.unwrap_or_else(|| 42) == 42)
assert(is_some(option) && is_none(absent))
assert(option_or(absent, 42) == 42)
let good: Result<int,str> = Ok(1)
let bad: Result<int,str> = Err("error")
assert(good.isOk())
assert(bad.isErr())
assert(good.map(plus) == Ok(2))
assert(bad.mapErr(message) == Err("error!"))
assert(good.andThen(transform) == Ok(2))
assert(isOk(good))
assert(isErr(bad))
assert(resultOr(bad, 42) == 42)
assert(good.is_ok() && bad.is_err())
assert(bad.map_err(message) == Err("error!"))
assert(good.and_then(transform) == Ok(2))
assert(bad.or_else(|e| Ok(e.len())) == Ok(5))
assert(good.unwrap_or(42) == 1)
assert(bad.unwrap_or_else(|e| e.len()) == 5)
assert(is_ok(good) && is_err(bad))
assert(result_or(bad, 42) == 42)

let array = [1]
array.push(2)
array.insert(0,3)
assert(array.len() == 3)
assert(array.contains(2))
assert(array.remove(0) == 3)
assert(array.iter().next() == Some(1))
assert(array.pop() == 2)
assert(array.popOption() == Some(1))
assert(array.removeOption(0) == None)
array.clear()
assert(array.isEmpty())
array.append(4)
array.extend([5,6])
assert(array.index(6) == 2)
array.reverse()
assert(array == [6,5,4])
assert(array.shallow_copy() == array && array.deep_copy() == array)
assert(array.as_reversed() == [4,5,6] && array.to_reversed() == [4,5,6])
assert(array.as_sorted() == [4,5,6] && array.to_sorted() == [4,5,6])
assert(array.is_sorted(reverse: true))
array.sort()
assert(array.is_sorted() && array.index_of(4) == 0)
assert(array.find_index(5) == Some(1) && array.get_option(-1) == Some(6))
assert(array.remove_at(1) == 5 && array.remove_at_option(0) == Some(4))
assert(array.pop_option() == Some(6) && array.is_empty())
let dict = {"a":1}
dict.insert("b",2)
assert(dict.containsKey("b"))
assert(dict.keys() == ["a","b"])
assert(dict.values() == [1,2])
assert(dict.items() == [("a",1),("b",2)])
assert(dict.len() == 2)
assert(dict.get("a") == 1)
assert(dict.getOption("b") == Some(2))
assert(dict.setdefault("b",9) == 2)
dict.update([("b",2)])
assert(dict.iter().next() == Some(("a",1)))
assert(dict.remove("a") == 1)
assert(dict.removeOption("b") == Some(2))
assert(dict.isEmpty())
assert(dict.get_or("a", 1) == 1 && dict.is_empty())
assert(dict.get_or_insert("a", 2) == 2 && dict.contains_key("a"))
assert(dict.get_option("a") == Some(2))
assert(dict.shallow_copy() == dict && dict.deep_copy() == dict)
assert(dict.to_keys() == ["a"])
assert(dict.as_values() == [2] && dict.to_values() == [2])
assert(dict.as_items() == [("a",2)] && dict.to_items() == [("a",2)])
assert(dict.remove_option("a") == Some(2))
dict.clear()

let dynamic:any = 1
assert(dynamic.eq(1))
assert(int("0xff",base:0)==255)
assert(float("-1.25e1")==-12.5)
assert(str(true)=="true")
assert(!bool([]))
assert(abs(-7)==7)
let flag = true
assert(!flag.bitand(false))
assert(flag.bitor(false))
assert(!flag.bitxor(true))
assert(flag.and(true))
assert(flag.or(false))
assert(flag.eq(true))
assert(!flag.not())
let text = "a"
assert(text.add("b") == "ab")
assert(text.eq("a"))
assert(text.lt("ab"))
assert(text.le("a"))
assert(text.gt("Z"))
assert(text.ge("a"))
assert(text.len() == 1)
assert(!text.isEmpty())
assert(text.iter().next() == Some("a"))
assert(text.split("a") == ["",""])
assert(text.splitlines() == ["a"])
assert(text.strip() == "a")
assert(text.lower() == "a")
assert(text.upper() == "A")
assert(text.startswith("a"))
assert(text.endswith("a"))
assert(text.contains("a"))
assert(text.replace("a","b") == "b")
assert(text.join(["x","y"]) == "xay")
assert(!text.is_empty() && text.starts_with("a") && text.ends_with("a"))
assert(text.split_lines() == ["a"])
assert(text.to_lowercase() == "a" && text.to_uppercase() == "A")
assert(text.to_trimmed() == "a" && text.to_replaced("a","b") == "b")
"#,
    );
    for (receiver, ty) in [("whole", "int"), ("real", "float")] {
        let math = r#"
let x: NUMBER = 6
assert(x.add(2) == 8)
assert(x.sub(2) == 4)
assert(x.mul(2) == 12)
assert(x.div(2) == 3)
assert(x.floordiv(4) == 1)
assert(x.rem(4) == 2)
assert(x.pow(2) == 36)
assert(x.eq(6))
assert(x.lt(7))
assert(x.le(6))
assert(x.gt(5))
assert(x.ge(6))
assert(x.neg() == -6)
"#;
        examples.push_str(&math.replace("NUMBER", ty).replace('x', receiver));
    }
    examples.push_str(
        r#"
assert(whole.bitand(3) == 2)
assert(whole.bitor(3) == 7)
assert(whole.bitxor(3) == 5)
assert(whole.shl(1) == 12)
assert(whole.shr(1) == 3)
assert(whole.invert() == -7)
"#,
    );
    run(&examples);

    let docs = include_str!("../../../stdlib/core/README.md");
    let verify = |name: &str, receivers: &[&str]| {
        assert!(docs.contains(name), "missing core documentation for {name}");
        assert!(
            receivers
                .iter()
                .any(|receiver| examples.contains(&format!("{receiver}{name}("))),
            "missing example for {receivers:?} {name}"
        );
    };
    for (_, program) in u_syntax::core_programs() {
        for stmt in &program.items {
            u_syntax::validate_lang_link(stmt, None).unwrap();
            let (receivers, members): (&[&str], _) = match stmt {
                Stmt::Class { name, body, .. } => {
                    let receiver = match name.as_str() {
                        "int" => "whole.",
                        "float" => "real.",
                        "bool" => "flag.",
                        "str" => "text.",
                        "any" => "dynamic.",
                        "Array" => "array.",
                        "Dict" => "dict.",
                        other => panic!("undocumented core type {other}"),
                    };
                    (&[receiver], body)
                }
                Stmt::Enum { name, methods, .. } if name == "Option" => {
                    (&["option.", "absent."], methods)
                }
                Stmt::Enum { name, methods, .. } if name == "Result" => {
                    (&["good.", "bad."], methods)
                }
                Stmt::Def { name, .. } => {
                    verify(name, &[""]);
                    continue;
                }
                Stmt::Impl { .. } | Stmt::Interface { .. } => continue,
                _ => panic!("unexpected core declaration {stmt:?}"),
            };
            for method in members {
                let Stmt::Def { name, .. } = method else {
                    panic!("unexpected core member {method:?}")
                };
                verify(name, receivers);
            }
        }
    }
}
