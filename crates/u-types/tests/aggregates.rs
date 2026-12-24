use std::collections::HashMap;
use u_types::{Analysis, Type};

fn check(source: &str) -> Analysis {
    let program = u_syntax::parse("reduce.u", source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    u_types::analyze(&program, "reduce.u", source, &[], &HashMap::new())
}

#[test]
fn infer_the_result_of_each_consumer() {
    for (source, expected) in [
        ("sum(range(4))", "int"),
        ("sum(range(3), start: 0.5)", "float"),
        ("sum([1, 2.5])", "float"),
        ("min(x for x in [1, 2])", "int"),
        ("max((1.0, 2.0))", "float"),
        ("let f = sum; f([1], 0.5)", "float"),
        ("any_of(x > 1 for x in range(5))", "bool"),
        ("let xs: any = [true]; all_of(xs)", "bool"),
        ("collect(range(4))", "[int]"),
        (r#"collect(enumerate("abc"))"#, "[(int, str)]"),
        (r#"collect({"a": 1})"#, "[(str, int)]"),
        ("collect(x * 2 for x in range(2))", "[int]"),
        ("fn sum(text:str) -> str: text; sum(\"ok\")", "str"),
        ("fn min(a:int,b:int) -> int: a; min(2,3)", "int"),
    ] {
        let analysis = check(source);
        assert!(
            analysis.errors.is_empty(),
            "{source}: {:?}",
            analysis.errors
        );
        assert_eq!(
            analysis.expr_types.last().unwrap().1,
            u_types::parse_type(expected),
            "{source}"
        );
    }
}

#[test]
fn sums_widen_only_when_a_float_must_contribute() {
    use Type::*;
    let either = || Union(vec![Int, Float]);
    for (source, expected) in [
        ("sum([])", Int),
        ("sum([], start: 11)", Int),
        ("sum([], 0.5)", Float),
        ("sum([1.0])", Float),
        ("let half:float = 0.5; sum([1, half])", Float),
        ("let t=(2.5,1); sum(t)", Float),
        ("sum(...[[1, 2.5]])", Float),
        ("sum(...([1, 2.5], 2))", Float),
        ("let xs:[float]=[]; sum(xs)", either()),
        ("let xs=[1, 2.5]; sum(xs)", either()),
        ("sum([if true: 1 else: 2.5])", either()),
        ("sum([if true: 1 else: 2.5, 2.0])", Float),
        ("sum((if true: 1 else: 2.5, 1))", either()),
        ("sum([1], if true: 2 else: 3.0)", either()),
        ("sum([1.0], if true: 2 else: 3.0)", Float),
        ("sum([1], start: 0.0)", Float),
        ("sum(1.5 for n in range(3) if n < 0)", either()),
        ("sum([1.5 for n in range(3)])", either()),
        ("sum((1.5 for n in range(3)), start: 0.0)", Float),
        ("let start:[float]=[]; sum([1], ...start)", either()),
        (
            "let first:[int]=[]; let second:[float]=[]; sum([1], ...first, ...second)",
            either(),
        ),
        ("let opts:Dict<str,float>={}; sum([1], ...:opts)", either()),
        ("let f=sum; let xs:[float]=[]; f(xs)", either()),
        ("let f=sum; f([2, 1.0])", Float),
        ("let x:any=2; sum([x, 1.0])", Any),
        ("let x:any=2; sum([x], start: 1.0)", Any),
        ("let a:[float]=[]; let s=sum(a); (s+1)/2", either()),
        ("let f:fn([float])->float=sum; f([])", Float),
        ("let f:fn((int,float))->float=sum; f((1,2.0))", Float),
    ] {
        let info = check(source);
        assert!(info.errors.is_empty(), "{source}: {:?}", info.errors);
        assert_eq!(info.expr_types.last().unwrap().1, expected, "{source}");
    }
    for source in [
        "let xs:[float]=[]; let n:int=sum(xs)",
        "let f:fn([float])->int=sum",
        "let f:fn([int],float)->int=sum",
        "let f:fn((int,float))->int=sum",
        "sum([1.0, true])",
        "sum([], start: false)",
        "sum(...[[1.0, false]])",
        "sum([1], ...:[1])",
        "sum([1.0], if true: 2 else: false)",
        "sum([1.0], 1, start: 1.0)",
        "sum([1], ...: {\"start\": 0.5}, start: 1)",
        "sum([\"bad\"], start: 0.5)",
    ] {
        assert!(!check(source).errors.is_empty(), "accepted {source}");
    }
}

#[test]
fn invalid_sum_start_points_to_the_expansion_that_can_supply_it() {
    let code = "let absent:[int]=[]; let bad:[bool]=[true]; sum([1], ...absent, ...bad)";
    let info = check(code);
    assert_eq!(info.errors.len(), 1, "{:?}", info.errors);
    let error = &info.errors[0];
    assert!(error.message.contains("start must be numeric"));
    assert_eq!(error.span.offset(), code.find("...bad").unwrap());
}

#[test]
fn checker_enforces_the_same_argument_and_callback_contracts() {
    let ok = check(
        r#"
let reduce: fn([int]) -> int = sum
let add: fn([int], float) -> float = sum
let gather: fn(str) -> [str] = collect
let least: fn([int]) -> int = min
let some: fn([bool]) -> bool = any_of
let dynamic: any = all_of([true])
reduce([1])
"#,
    );
    assert!(ok.errors.is_empty(), "{:?}", ok.errors);
    assert_eq!(ok.expr_types.last().unwrap().1, Type::Int);
    for source in [
        "sum([true])",
        "sum([1], start: false)",
        "sum([1], 2, start: 0)",
        "sum(items: [1])",
        "sum([1], bad: 0)",
        "min([true,1])",
        "max([1, \"two\"])",
        "any_of([1])",
        "all_of([false, 0])",
        "collect(7)",
        "max([], [])",
        "let f: fn([str]) -> int = sum",
        "let predicate: fn([int]) -> bool = all_of",
        "let n:int = sum([1], 0.5)",
        "let a:[str] = collect(range(3))",
    ] {
        assert!(!check(source).errors.is_empty(), "accepted {source}");
    }
}

#[test]
fn extrema_preserve_input_types_and_only_include_reachable_fallbacks() {
    use Type::*;
    for (source, expected) in [
        ("max(1, 3, 2)", Int),
        ("min([true, false])", Bool),
        (r#"min("β🧪a")"#, Str),
        ("max((1, 2.5))", Union(vec![Int, Float])),
        ("min(1.5, 2)", Union(vec![Float, Int])),
        ("max(...[1, 2.5])", Union(vec![Int, Float])),
        ("let values=[1,2]; max(...values)", Int),
        (r#"min([], default: "no data")"#, Str),
        (r#"max("", default: 2)"#, Int),
        (r#"min(...[[]], ...:{"default": false})"#, Bool),
        (r#"max([1, 2], default: "empty")"#, Int),
        (r#"let pair=(1,2); min(pair, default:false)"#, Int),
        (
            r#"let xs=[1]; max(xs, default:"missing")"#,
            Union(vec![Int, Str]),
        ),
        (r#"max(range(4), default: false)"#, Union(vec![Int, Bool])),
        (
            "let biggest=max; biggest([[1], [2]], key: len)",
            Array(Box::new(Int)),
        ),
        ("min([[1],[2]], key: max)", Array(Box::new(Int))),
        ("min(1, true, key: |n:any| 1)", Union(vec![Int, Bool])),
        (
            r#"max({"x":3}, key: |row: (str,int)| row[1])"#,
            Tuple(vec![Str, Int]),
        ),
        ("let low:fn(int,int)->int=min; low(2,1)", Int),
        (
            "let high:fn(str,str,str)->str=max; high(\"a\",\"b\",\"c\")",
            Str,
        ),
        ("let pick=if true:min else:max; pick(1,2)", Int),
        ("fn best(f: fn([int])->int)->int: f([1,2]); best(max)", Int),
    ] {
        let info = check(source);
        assert!(info.errors.is_empty(), "{source}: {:?}", info.errors);
        assert_eq!(info.expr_types.last().unwrap().1, expected, "{source}");
    }
}

#[test]
fn ordering_key_hints_follow_the_possible_spread_arities() {
    use Type::*;
    let row = || Tuple(vec![Str, Int]);
    for (source, item, result) in [
        (
            r#"let rows=(("z",2),("a",1)); min(...rows,key:|x|x[-1])"#,
            row(),
            row(),
        ),
        (r#"max(...[("z",2),("a",1)],key:|x|x[-1])"#, row(), row()),
        // The array length can change. One row means a call over its fields.
        (
            r#"let rows=[("z",2),("a",1)]; min(...rows,key:|x|x[-1])"#,
            Any,
            Union(vec![Str, Int, row()]),
        ),
        ("let xs=[2,1]; min(...xs,key:|x|x+1)", Int, Int),
        (r#"let xs=["b","a"]; max(...xs,key:|x|x.upper())"#, Str, Str),
        ("let more=[1]; max(3,...more,2,key:|x|x+1)", Int, Int),
        (
            "let rows=[(1,2)]; max(...rows,key:|x|x+1,default:false)",
            Int,
            Int,
        ),
        (
            "let rest:[int]=[]; min(...rest,[4,2],default:false,key:|x|x+1)",
            Int,
            Int,
        ),
        (
            "let rows=[(1,2)]; sorted(...rows,key:|x|x+1)",
            Int,
            Array(Box::new(Int)),
        ),
    ] {
        let info = check(source);
        assert!(info.errors.is_empty(), "{source}: {:?}", info.errors);
        let offset = source.find("|x|").unwrap() + 1;
        assert!(
            info.expr_types.contains(&(offset..offset + 1, item)),
            "{source}: {:?}",
            info.expr_types
        );
        assert_eq!(info.expr_types.last().unwrap().1, result, "{source}");
    }
    for source in [
        "let xs=[2,1]; min(...xs,key:|x|x.upper())",
        "let xs=[2,1]; max(0,...xs,3,key:|x|x.upper())",
        "let rows=[(1,2)]; min(...rows,key:|x|x.upper(),default:false)",
        "let rows=[(1,2)]; sorted(...rows,key:|x|x.upper())",
        "let rows=((1,2),(3,4)); min(...rows,key:|x|x[2])",
        "let rows=((1,2),(3,4)); max(...rows,default:0,key:|x|x[0])",
    ] {
        assert!(!check(source).errors.is_empty(), "accepted {source}");
    }
}

#[test]
fn extrema_keep_successful_single_sources_among_open_spreads() {
    use Type::*;
    let row = || Tuple(vec![Str, Str]);
    for (source, expected) in [
        (
            r#"let rows=[("z",2),("a",1)]; min(...rows,key:|x:(str,int)|x[-1])"#,
            Tuple(vec![Str, Int]),
        ),
        (
            r#"let rows=[("z","q")]; let rest:[int]=[]; min(...rows,...rest,key:|x|1)"#,
            Union(vec![Str, row(), Int]),
        ),
        (
            r#"let rows=[("z","q")]; let rest:[int]=[]; min(...rows,...rest,key:|x:str|x)"#,
            Str,
        ),
        (
            r#"let rows=[("z","q")]; let rest:[int]=[]; max(...rows,...rest,key:len)"#,
            Union(vec![Str, row()]),
        ),
        (
            r#"let rows=[("z","q")]; let more:[(int,int)]=[]; max(...rows,...more,key:len)"#,
            Union(vec![Str, row(), Tuple(vec![Int, Int])]),
        ),
        (r#"let rest:[int]=[]; min(("z","q"),...rest)"#, Str),
    ] {
        let info = check(source);
        assert!(info.errors.is_empty(), "{source}: {:?}", info.errors);
        assert_eq!(info.expr_types.last().unwrap().1, expected, "{source}");
    }
}

#[test]
fn extrema_reject_invalid_shapes_and_key_contracts_before_execution() {
    for source in [
        "max()",
        "min(1)",
        "min(items: [2])",
        "min([1], reverse:true)",
        "min(1, 2, default:0)",
        "max(...[1, 2], default:0)",
        "max([1], 2)",
        "max(1, false)",
        "min([1,2], key:1)",
        "min([1,2], key: |x:str| x)",
        "min(1,2,key: |x:bool| 1)",
        "min([true], key: |x:bool| [x])",
        "min(1, 2, key: |x:int,y:int| x)",
        "let chosen=max; chosen([1],key: |x:int| if true:1 else:false)",
        "max(1, true, key: |x:int| x)",
        "let bad:fn(int)->int=max",
        "let bad:fn(int,bool)->int=max",
        "let bad:fn()->int=min",
        "let n:int=min([], default:false)",
        "let xs:[int]=[]; let n:int=max(xs, default:false)",
        "let n:int=max(1,2.5)",
    ] {
        assert!(!check(source).errors.is_empty(), "accepted {source}");
    }
}

#[test]
fn ordering_preserves_record_and_sequence_types_including_aliases() {
    for (source, expected) in [
        ("sorted(range(4), reverse: true)", "[int]"),
        ("sorted((1.0, 2.0))", "[float]"),
        ("sorted(\"βa\")", "[str]"),
        ("sorted([true, false])", "[bool]"),
        ("sorted([[2],[1]], key: len)", "[[int]]"),
        (
            "let f = sorted; f(enumerate(\"ba\"), key: |r: (int, str)| r[1])",
            "[(int, str)]",
        ),
        ("let it = reversed; it((1,2))", "Iterator<int>"),
        ("reversed(\"🌳\")", "Iterator<str>"),
        ("let xs: any = [1]; sorted(xs, key: |n:int| -n)", "[any]"),
        ("fn sorted(x: int) -> int: x; sorted(4)", "int"),
        ("fn reversed(x: bool) -> bool: x; reversed(true)", "bool"),
    ] {
        let info = check(source);
        assert!(info.errors.is_empty(), "{source}: {:?}", info.errors);
        assert_eq!(
            info.expr_types.last().unwrap().1,
            u_types::parse_type(expected),
            "{source}"
        );
    }
    for source in [
        "sorted([1], true)",
        "sorted([1], reverse: 1)",
        "sorted([1], key: |x: str| x)",
        "sorted([1], key: |x: int| [x])",
        "sorted([1], key: |x: int, y: int| y)",
        "sorted([1, true])",
        "let unknown:any = 4; sorted([1, true, unknown])",
        "sorted([[1]])",
        "sorted(items: [1])",
        "sorted([1], missing: 0)",
        "reversed(range(2))",
        "reversed({1: 1})",
        "reversed(items: [1])",
        "let f: fn([[int]]) -> [[int]] = sorted",
        "let f: fn(Iterator<int>) -> Iterator<int> = reversed",
    ] {
        assert!(!check(source).errors.is_empty(), "accepted {source}");
    }
}
