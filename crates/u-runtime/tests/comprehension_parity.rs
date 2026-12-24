//! End-to-end row semantics with and without checker metadata, including
//! the cursor state left by a failed evaluation.
use std::{collections::HashMap, fmt::Debug};
use u_runtime::{Engine, Interpreter, RuntimeError, Value};

#[path = "comprehension_parity/loop_stores.rs"]
mod loop_stores;

const FILE: &str = "rows.u";

fn parity<T: Debug + PartialEq>(
    text: &str,
    inspect: impl Fn(&mut Interpreter, Result<Value, RuntimeError>) -> T,
) -> T {
    let ast = u_syntax::parse(FILE, text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    let info = u_types::analyze(&ast, FILE, text, &[], &HashMap::new());
    assert!(info.errors.is_empty(), "{text}\n{:?}", info.errors);
    let run = |engine, checked| {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        if checked {
            vm.set_expression_types(HashMap::from([(FILE.into(), info.expr_types.clone())]));
            vm.set_argument_types(HashMap::from([(FILE.into(), info.argument_types.clone())]));
            vm.set_call_contracts(HashMap::from([(FILE.into(), info.call_contracts.clone())]));
        }
        let result = vm.run(&ast, FILE, text);
        inspect(&mut vm, result)
    };
    let raw = run(Engine::Interpreter, false);
    assert_eq!(run(Engine::Auto, false), raw, "untyped embedding\n{text}");
    let reference = run(Engine::Interpreter, true);
    let auto = run(Engine::Auto, true);
    assert_eq!(auto, reference, "checked embedding\n{text}");
    auto
}

fn check(text: &str, expected: &str) {
    let got = parity(text, |_, result| {
        result.unwrap_or_else(|e| panic!("{text}\n{e}")).to_string()
    });
    assert_eq!(got, expected, "{text}");
}

#[test]
fn scalar_rows_apply_filters_before_the_element_and_preserve_order() {
    let rows = parity(
        "[((n * n + 3) ^ (n << 1)) - 2*n for n in range(1024) if n > 0 if n <= 975 if n % 5 != 0]",
        |_, result| {
            let Value::Array(rows) = result.unwrap() else {
                panic!("expected array")
            };
            rows.borrow()
                .iter()
                .map(|value| match value {
                    Value::Int(n) => *n,
                    _ => panic!("integer row changed type: {value}"),
                })
                .collect::<Vec<_>>()
        },
    );
    let expected: Vec<i64> = (1..=975)
        .filter(|n| n % 5 != 0)
        .map(|n| ((n * n + 3) ^ (n << 1)) - 2 * n)
        .collect();
    assert_eq!(rows, expected);
    check("[n for n in range(6) if 0 < n <= 3]", "[1, 2, 3]");
    check("[10 / x for x in range(0)]", "[]");
    check(
        "[10 / x for x in range(5) if x != 0 if 10 / x >= 3]",
        "[10, 5, 3]",
    );
    check(
        "collect(x == 0 || 12 / x > 4 for x in range(5))",
        "[true, true, true, false, false]",
    );
}

#[test]
fn wide_captures_and_tuple_bindings_fall_back_without_losing_values() {
    // Exercise both sides of the scratch-register limit, including
    // expressions whose intermediate values need additional slots.
    for width in [7, 8, 15, 16, 17, 20] {
        let names = (0..width).map(|i| format!("k{i}")).collect::<Vec<_>>();
        let values = (0..width).map(|i| i.to_string()).collect::<Vec<_>>();
        let bindings = names
            .iter()
            .zip(&values)
            .map(|(name, value)| format!("let {name}={value}\n"))
            .collect::<String>();
        let total = width * (width - 1) / 2;
        check(
            &format!("{bindings}[n+{} for n in range(2)]", names.join("+")),
            &format!("[{total}, {}]", total + 1),
        );
        check(
            &format!(
                "collect(k0-k{} for ({}) in [({})])",
                width - 1,
                names.join(","),
                values.join(",")
            ),
            &format!("[{}]", 1 - width),
        );
    }
}

#[test]
fn widening_and_dynamic_rows_preserve_each_runtime_numeric_kind() {
    // Display cannot distinguish an integer from a whole-valued float.
    // Include the sign of zero and the transition back from float to int.
    for source in [
        "let xs:any=[3,3.0,4.0,4,-0.0]; [x / 2 for x in xs]",
        "let xs:any=[3,3.0,4.0,4,-0.0]; collect(x / 2 for x in xs)",
    ] {
        parity(source, |_, result| {
            let Value::Array(rows) = result.unwrap() else {
                panic!()
            };
            assert!(
                matches!(&rows.borrow()[..],
                [Value::Int(1),Value::Float(1.5),Value::Float(2.0),Value::Int(2),Value::Float(z)]
                if z.to_bits()==(-0.0f64).to_bits()),
                "{source}: {rows:?}"
            );
        });
    }
    for source in [
        "let xs:[float]=[1,2,3]; [x / 2 for x in xs]",
        "let xs:Iterator<float>=(x for x in range(1,4)); collect(x / 2 for x in xs)",
    ] {
        parity(source, |_, result| {
            let Value::Array(rows) = result.unwrap() else {
                panic!()
            };
            assert!(
                matches!(
                    &rows.borrow()[..],
                    [Value::Float(0.5), Value::Float(1.0), Value::Float(1.5)]
                ),
                "{source}: {rows:?}"
            );
        });
    }
}

#[test]
fn captures_are_live_across_yields_while_the_outer_input_is_a_snapshot() {
    check(
        r#"
let offset:any=10
let cutoff=0
let samples=[1,2,3,4]
let g=(n+offset for n in samples if n>cutoff)
let alias=g
let a=g.next()
samples.clear()
offset=0.5
cutoff=2
let b=alias.next()
offset=100
(a,b,collect(g),alias.next())
"#,
        "(Some(11), Some(3.5), [104], None)",
    );
    check(
        r#"
fn samples(base:int) -> Iterator<int>: (base+i for i in range(3))
let a=samples(10)
let b=samples(80)
(a.next(),b.next(),a.next(),b.next(),collect(a),collect(b))
"#,
        "(Some(10), Some(80), Some(11), Some(81), [12], [82])",
    );
}

#[test]
fn unpacked_and_nested_rows_keep_their_own_bindings() {
    check(
        r#"
let x=41
let pairs=zip([2,4,6,8],[3,5,7,9],strict:true)
let eager=[i+x*y for (i,(x,y)) in enumerate(pairs,start:2) if x!=4]
let lazy=collect(a+b*c for a,b,c in zip(range(3),[2,3,4],[3,4,5]) if b>=3)
let nested=[x*10+y for x in [1,3] for y in range(x,x+2)]
let shadow=[x for x in [1,3] for x in range(x,x+2)]
let ends=collect(a+b for (a,..._,b) in [[1,2],[3,4,5],[6,7,8,9]])
(x,eager,lazy,nested,shadow,ends)
"#,
        "(41, [8, 46, 77], [13, 22], [11, 12, 33, 34], [1, 2, 3, 4], [3, 8, 15])",
    );
}

#[test]
fn flat_array_rows_apply_live_lookups_and_keep_the_original_input_snapshot() {
    check(
        r#"
let rows=[[0,2],[1,3],[-1,4],[0,0]]
let values=[5,7]
let scale=2
let dot=0
for (i,w) in rows { dot+=values[i]*w }
let g=(values[i]*w*scale for (i,w) in rows if w>0)
let first=g.next()
rows[1][1]=10
values[1]=11
scale=3
let live=[values[i]*w for (i,w) in rows if w>0]
(dot,first,collect(g),live)
"#,
        "(59, Some(20), [99, 132], [10, 110, 44])",
    );
    check(
        r#"
let xs:any=[[4,2],(9,3),[7.5,1.5],[1,0]]
collect(a/b for (a,b) in xs if b!=0)
"#,
        "[2, 3, 5]",
    );
}

#[test]
fn flat_output_fields_keep_shapes_live_captures_and_independent_storage() {
    check(
        "let rows=[[i,v] for (i,v) in enumerate([10,20,30])]; let saved=rows; rows[0][1]=-8; (saved,rows)",
        "([[0, 10], [1, 20], [2, 30]], [[0, -8], [1, 20], [2, 30]])",
    );
    check(
        r#"
let scale=2
let data=[3,4,5]
let g=((i,data[i]*scale,i>=0 && i<2) for i in range(3))
let a=g.next()
scale=3
data[1]=6
(a,collect(g))
"#,
        "(Some((0, 6, true)), [(1, 18, true), (2, 15, false)])",
    );
    check(
        "let xs:any=[1,2.5,true,\"end\"]; let rows=collect([x,x] for x in xs); rows[0][0]=7; rows",
        "[[7, 1], [2.5, 2.5], [true, true], [end, end]]",
    );
    check(
        "([(n,) for n in range(3)], [() for i in range(2)], [[] for i in range(2)])",
        "([(0,), (1,), (2,)], [(), ()], [[], []])",
    );
    check(
        "let log:[int]=[]; fn record(n:int)->int { log.append(n); n }; let rows=collect([record(x),record(-x)] for x in range(1,3)); (rows,log)",
        "([[1, -1], [2, -2]], [1, -1, 2, -2])",
    );
}

#[test]
fn flat_output_optimizations_do_not_bypass_the_strict_bytecode_policy() {
    let text = "let marker=1; [[x,x+1] for x in range(3)]";
    let ast = u_syntax::parse(FILE, text).unwrap();
    let mut vm = Interpreter::default();
    vm.set_engine(Engine::Bytecode);
    let error = vm.run(&ast, FILE, text).unwrap_err();
    assert!(error.message.contains("requires the interpreter"));
    vm.set_engine(Engine::Interpreter);
    let check = u_syntax::parse(FILE, "marker").unwrap();
    let error = vm.run(&check, FILE, "marker").unwrap_err();
    assert!(error.message.contains("unknown variable"));
}

#[test]
fn failed_output_fields_preserve_first_error_prior_rows_and_cursor_state() {
    failure(
        "let it=iter([4,0,7]); let g=([x+1,12/x] for x in it); let good=g.next(); g.next()",
        "division by zero",
        "12/x",
        "(good,g.next(),it.next())",
        "(Some([5, 3]), None, Some(7))",
    );
    failure(
        "let it=iter([1,9223372036854775807,4]); [(x,x+1,1/x) for x in it]",
        "integer overflow",
        "x+1",
        "it.next()",
        "Some(4)",
    );
    failure(
        "let xs=range(2); let ys=range(4); let g=([i,j] for i,j in zip(xs,ys,strict:true)); collect(g)",
        "argument 2 is longer",
        "zip(xs,ys,strict:true)",
        "(g.next(),ys.next())",
        "(None, Some(3))",
    );
}

#[test]
fn an_irregular_array_row_fails_before_filters_or_stores_and_consumes_no_extra_input() {
    failure(
        "let it=iter([[3,2],[0,0,4],[7,8]]); let g=(a*b for (a,b) in it if b!=0); g.next(); g.next()",
        "expected 2 values to unpack, found 3",
        "(a,b)",
        "(g.next(),it.next())",
        "(None, Some([7, 8]))",
    );
    failure(
        "let it=iter([[4,2],[5,0],[6,3]]); let z=1; for (a,b) in it {z+=a/b}",
        "division by zero",
        "a/b",
        "(z,it.next())",
        "(3, Some([6, 3]))",
    );
}

#[test]
fn each_pull_can_change_a_scalar_capture_even_on_rejected_rows() {
    check(
        r#"
let offset=0
class Counter { let n=0 }
impl Iterator<int> for Counter {
    fn next()->Option<int> {
        self.n+=1
        offset+=10
        if self.n<=4: Some(self.n) else: None
    }
}
let c=Counter()
let out=[n+offset for n in c if n%2==1]
let g=(n+offset for n in Counter() if n>1)
let first=g.next()
(out,c.n,first,offset,collect(g),offset)
"#,
        "([11, 33], 5, Some(72), 70, [83, 94], 100)",
    );
}

#[test]
fn dynamic_operator_fallback_does_not_replay_the_filter_or_input() {
    check(
        r#"
let events:[int]=[]
class Sample {
    let n=0
    fn init(n:int) {self.n=n}
}
impl Eq<int> for Sample {
    fn eq(other:int)->bool {events.append(self.n); self.n==other}
}
impl Add<int,int> for Sample {
    fn add(other:int)->int {events.append(-self.n); self.n+other}
}
let values:any=[1,Sample(2),3.5,Sample(0),4,Sample(5)]
let out=[v+10 for v in values if v!=0]
(out,events)
"#,
        "([11, 12, 13.5, 14, 15], [2, -2, 0, 5, -5])",
    );
}

#[test]
fn short_circuit_consumers_do_not_evaluate_or_prefetch_the_tail() {
    check(
        r#"
let it=iter([4,2,0,3])
let flags=(12/n==6 for n in it)
let found=any_of(flags)
let next=it.next()
let remaining=collect(flags)
let other=iter([1,2,0,4])
let all=all_of(12/n>8 for n in other)
(found,next,remaining,all,collect(other))
"#,
        "(true, Some(0), [false], false, [0, 4])",
    );
    check(
        r#"
let outer=iter([0,1,2,3])
let opened:[int]=[]
fn inner(n:int)->Iterator<int> { opened.append(n); range(n) }
let stream=(10*i+j for i in outer if i>0 for j in inner(i))
let a=stream.next()
let b=stream.next()
(a,b,opened,outer.next(),stream.next())
"#,
        "(Some(10), Some(20), [1, 2], Some(3), Some(21))",
    );
}

#[test]
fn short_circuit_rows_keep_live_bounds_and_the_aliased_cursor_position() {
    check(
        r#"
let lo=1
let hi=4
let count=sum(1 for i in range(10) if lo<=i<hi)
let window=(i for i in range(7) if lo<=i<hi)
let a=window.next()
lo=3
hi=6
let source=iter([0,6,2,3,0])
let alias=source
let flags=(x!=0 && 10/x>1 for x in source)
let found=any_of(flags)
let next=alias.next()
let values=[0<x<12/x for x in [0,1,3,4]]
(count,a,collect(window),found,next,collect(flags),values)
"#,
        "(3, Some(1), [3, 4, 5], true, Some(3), [false], [false, true, true, false])",
    );
    check(
        r#"
let xs=[9007199254740991,9007199254740992,9007199254740993]
[9007199254740992.0<x<=9007199254740993 for x in xs]
"#,
        "[false, false, true]",
    );
}

#[test]
fn reached_predicate_errors_keep_the_source_span_and_stop_on_the_failing_row() {
    failure(
        "let it=iter([-1,2,0,4]); let g=(x<0 || 12/x>0 for x in it); g.next(); g.next(); g.next()",
        "division by zero",
        "12/x",
        "(g.next(),it.next())",
        "(None, Some(4))",
    );
    failure(
        "let it=iter([-1,0,4]); let z=false; for x in it {z=x<0 || 1<12/x<7}",
        "division by zero",
        "12/x",
        "(z,it.next())",
        "(true, Some(4))",
    );
    failure(
        "let bad:any=1; let it=iter([false,true,false]); [x && bad for x in it]",
        "invalid operands for And",
        "x && bad",
        "it.next()",
        "Some(false)",
    );
}

#[test]
fn eager_returns_escape_the_enclosing_function_without_an_extra_pull() {
    check(
        r#"
fn find(it:Iterator<int>)->int {
    let values=[if n==3 { return n*10 } else:n for n in it]
    -1
}
fn filter(it:Iterator<int>)->int {
    let values=[n*n for n in it if (if n==2 { return n } else:true)]
    -1
}
let a=range(6)
let b=range(6)
(find(a),a.next(),filter(b),b.next())
"#,
        "(30, Some(4), 2, Some(3))",
    );
}

fn failure(text: &str, message: &str, culprit: &str, probe: &str, remaining: &str) {
    parity(text, |vm, result| {
        let error = result.unwrap_err();
        assert!(error.message.contains(message), "{text}\n{error}");
        let start = error.span.offset();
        assert_eq!(
            &text[start..start + error.span.len()],
            culprit,
            "{text}\n{error}"
        );
        assert_eq!(error.src.name(), FILE);
        let trace = error
            .trace
            .into_iter()
            .map(|site| (site.src.name().to_owned(), site.description, site.span))
            .collect::<Vec<_>>();
        let after = u_syntax::parse("after.u", probe).unwrap();
        let observed = vm.run(&after, "after.u", probe).unwrap();
        assert_eq!(observed.to_string(), remaining, "{text}");
        (error.message, error.span, trace)
    });
}

#[test]
fn a_reduction_reserves_the_generator_level_before_testing_the_first_row() {
    // At this call depth the generator itself can advance. Its binding
    // or the first filter operand then crosses the evaluation limit.
    failure(
        r#"
let it=range(4)
let g=(x+1 for x in it if x>=1)
fn probe(n:int)->int: if n==0: sum(g) else: probe(n-1)
probe(17)
"#,
        "nesting limit",
        "x",
        "(g.next(),it.next())",
        "(None, Some(1))",
    );
}

#[test]
fn errors_identify_the_original_expression_after_prior_rows_and_preserve_cursor_state() {
    for (values, element, reason) in [
        ("[2,0,9]", "12 / n", "division by zero"),
        ("[1,9223372036854775807,9]", "n + 1", "integer overflow"),
        ("[2,64,9]", "1 << n", "shift count"),
    ] {
        let text = format!(
            "let source=iter({values})\nfn batch()->[int]: [{element} for n in source]\nbatch()"
        );
        failure(&text, reason, element, "source.next()", "Some(9)");
    }
    failure(
        "let source=iter([2,0,9]); [n for n in source if 12 / n > 1]",
        "division by zero",
        "12 / n",
        "source.next()",
        "Some(9)",
    );
    failure(
        "let source=iter([2,0,9]); let g=(12 / n for n in source); g.next(); g.next()",
        "division by zero",
        "12 / n",
        "(g.next(),source.next())",
        "(None, Some(9))",
    );
}

#[test]
fn shadowed_rows_and_changing_external_operands_do_not_share_registers() {
    check(
        r#"
fn affine(scale:float,bias:int)->Iterator<float> {
    ((n*scale+bias)/2 for n in range(6) if n>bias)
}
let scale=200
let bias=50
collect(affine(2,1))
"#,
        "[2.5, 3.5, 4.5, 5.5]",
    );
    check(
        r#"
let skip=1
let it=iter([2,4,6,8,10])
let g=(n / (n-skip) for n in it if n!=skip)
let a=g.next()
skip=4
let b=g.next()
skip=10
(a,b,collect(g))
"#,
        "(Some(2), Some(3), [-4])",
    );
    check(
        r#"
let x=700
let scale:any=2
let bias:any=1
let enabled=true
let g=(-(x*scale+bias) for x in range(1,8) if !(x==4) if enabled)
let a=g.next()
scale=0.5
bias=-1.25
let b=g.next()
scale=3
bias=1
let c=g.next()
let d=g.next()
enabled=false
let scores=[x*scale+bias for (x,scale) in zip([2,3],[4,5])]
(a,b,c,d,g.next(),scores,x,scale)
"#,
        "(Some(-3), Some(0.25), Some(-10), Some(-16), None, [9, 16], 700, 3)",
    );
}

#[test]
fn an_overloaded_capture_can_change_other_captures_within_the_same_row() {
    check(
        r#"
let bias=1
class Scale {}
impl Mul<int,int> for Scale {
    fn mul(other:int)->int { bias+=10; other*3 }
}
let scale:any=2
let g=(scale*n+bias for n in range(1,5))
let a=g.next()
scale=Scale()
let b=g.next()
scale=0.5
(a,b,g.next(),g.next(),bias)
"#,
        "(Some(3), Some(17), Some(12.5), Some(13), 11)",
    );
}

#[test]
fn closures_saved_by_a_filter_retain_rejected_row_bindings() {
    check(
        r#"
let saved:[fn()->int]=[]
fn remember(f:fn()->int)->bool {saved.append(f); f()%2==0}
let eager=[n*n for n in range(4) if remember(||n)]
let lazy=collect(n*n for n in range(4,6) if remember(||n))
(eager,lazy,[f() for f in saved])
"#,
        "([0, 4], [16], [0, 1, 2, 3, 4, 5])",
    );
}

#[test]
fn generators_resume_safely_after_engine_or_metadata_changes() {
    let actual = parity(
        "let multiplier=2; let g=(multiplier*n for n in range(1,5)); g.next()",
        |vm, initial| {
            let mut values = vec![initial.unwrap().to_string()];
            let next = "multiplier+=1; g.next()";
            let program = u_syntax::parse("next.u", next).unwrap();
            for engine in [Engine::Interpreter, Engine::Auto, Engine::Auto] {
                vm.set_engine(engine);
                if engine == Engine::Auto {
                    vm.set_expression_types(HashMap::new());
                }
                values.push(vm.run(&program, "next.u", next).unwrap().to_string());
            }
            values
        },
    );
    assert_eq!(actual, ["Some(2)", "Some(6)", "Some(12)", "Some(20)"]);
}

#[test]
fn failed_row_guards_stop_at_the_correct_input_without_replaying_prior_rows() {
    failure(
        "let source:any=iter([true,1,false]); [0 for flag in source if flag]",
        "condition must be bool",
        "flag",
        "source.next()",
        "Some(false)",
    );
    failure(
        "let source=iter([1,-9223372036854775808,9]); [-n for n in source]",
        "integer overflow",
        "-n",
        "source.next()",
        "Some(9)",
    );
    failure(
        "let source=iter([1,2,9]); let scale:any=3; let g=(n*scale for n in source); g.next(); scale=false; g.next()",
        "invalid operands for Mul",
        "n*scale",
        "(g.next(),source.next())",
        "(None, Some(9))",
    );
    failure(
        "let source=iter([[1,2],[3],[4,5]]); [x+y for (x,y) in source]",
        "expected 2 values to unpack",
        "(x,y)",
        "source.next()",
        "Some([4, 5])",
    );
}

mod for_loops {
    use super::*;
    use std::{any::Any, cell::Cell, rc::Rc};
    use u_runtime::foreign::{CallArgs, CallbackContext, ForeignValue};

    #[test]
    fn reductions_match_independent_totals_for_zipped_and_indexed_inputs() {
        let xs: Vec<i64> = (0..257).map(|i| i % 17 - 8).collect();
        let ys: Vec<i64> = (0..257).map(|i| i % 13 - 6).collect();
        let sum: i64 = xs.iter().sum();
        let dot: i64 = xs.iter().zip(&ys).map(|(x, y)| x * y).sum();
        let reversed: i64 = xs.iter().zip(ys.iter().rev()).map(|(x, y)| x * y).sum();
        let program = format!(
            r#"
let xs={xs:?}
let ys={ys:?}
let total=0
for x in xs {{ total+=x }}
let zipped=0
for (x,y) in zip(xs,ys) {{ zipped+=x*y }}
let indexed=0
for i in range(len(xs)) {{ indexed=indexed+xs[i]*ys[i] }}
let backwards=0
for (i,j) in zip(range(-len(xs),0),range(-1,-len(xs)-1,-1)) {{ backwards+=xs[i]*ys[j] }}
let unchanged=42
for i in range(0) {{ unchanged+=xs[i] }}
(total,zipped,indexed,backwards,unchanged)
"#
        );
        check(&program, &format!("({sum}, {dot}, {dot}, {reversed}, 42)"));
    }

    #[test]
    fn nested_functions_rebind_their_inputs_and_widen_the_destination_on_each_store() {
        check(
            r#"
fn score(weights:[float], rows:[[int]]) -> [float] {
    let out:[float]=[]
    fn dot(row:[int])->float {
        let total:float=0
        for i in range(len(row)) { total+=row[i]*weights[i] }
        total
    }
    for row in rows { out.append(dot(row)) }
    out
}
let total=100
let row=[100]
let weights=[100]
let a=score([0.5,2.5], [[1,2],[3,-1],[]])
let b=score([2.5,0.5], [[1,2],[3,-1]])
let widened:float=0
for n in [2,5] { widened=n }
(a,b,total,row,weights,widened/2)
"#,
            "([5.5, -1, 0], [3.5, 7], 100, [100], [100], 2.5)",
        );
    }

    #[test]
    fn iteration_names_shadow_outer_slots_and_aliased_destinations_remain_visible() {
        check(
            r#"
let total=200
for total in [1,2,3] {total+=10}
for (total,n) in zip([1,2],[3,4]) {total=total+n}
let saved=&total
let xs=[3,4,5]
let source=&xs
let slot=&xs[1]
for i in [-1,-2,-3] {total+=source[i]}
for i in [0,2] {*slot+=xs[i]}
for n in [1,2] {total=*saved+n}
(total,*saved,*slot,xs)
"#,
            "(215, 215, 12, [3, 12, 5])",
        );
    }

    #[test]
    fn each_row_observes_changes_to_the_target_and_dynamic_operands() {
        check(
            r#"
let total:any=0
let factor:any=1
let prior:[any]=[]
fn next_value(n:int)->int {
    prior.append(total)
    if n==1 {total=0.5}
    if n==2 {total=10; factor=2.5}
    n
}
for v in (next_value(i) for i in range(4)) {total+=v*factor}
(total,prior)
"#,
            "(22.5, [0, 0, 1.5, 15])",
        );

        // The left side of += is pinned before the multiply reenters U.
        // The previous two rows must not be replayed when an operand changes.
        check(
            r#"
let total=10
let prior:[int]=[]
class Sample {}
impl Mul<int,int> for Sample {
    fn mul(other:int)->int {prior.append(total); total=1000; other*3}
}
let xs:any=[1,2,Sample(),3]
let ys=[2,5,3,4]
for i in range(4) {total+=xs[i]*ys[i]}
(total,prior)
"#,
            "(43, [22])",
        );
    }

    // A host iterator can call back into U between any two rows, including
    // on the final pull that signals exhaustion.
    #[derive(Clone)]
    struct HostRows {
        context: CallbackContext,
        before: Value,
        index: Rc<Cell<i64>>,
    }

    impl ForeignValue for HostRows {
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn get_member(&self, _: &str) -> Result<Value, String> {
            unreachable!()
        }
        fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
            unreachable!()
        }
        fn call(&self, _: CallArgs) -> Result<Value, String> {
            unreachable!()
        }
        fn display(&self) -> String {
            "rows".into()
        }
        fn get_item(&self, i: Value) -> Result<Value, String> {
            self.context
                .call_value(self.before.clone(), CallArgs::positional([i.clone()]))?;
            Ok(i)
        }
        fn iter(&self) -> Result<Rc<dyn ForeignValue>, String> {
            Ok(Rc::new(self.clone()))
        }
        fn next(&self) -> Result<Option<Value>, String> {
            let i = self.index.get();
            self.index.set(i + 1);
            self.context
                .call_value(self.before.clone(), CallArgs::positional([Value::Int(i)]))?;
            Ok((i < 3).then_some(Value::Int(i)))
        }
    }

    // The U fixture supplies a hook to run on each host access and a
    // consumer that reads the host object using iteration or indexing.
    fn with_host_rows(text: &str) -> String {
        parity(text, |vm, value| {
            let Value::Tuple(mut functions) = value.unwrap() else {
                panic!()
            };
            let consume = functions.pop().unwrap();
            let data = HostRows {
                context: vm.callback_context(),
                before: functions.pop().unwrap(),
                index: Rc::new(Cell::new(0)),
            };
            vm.call_value(
                consume,
                CallArgs::positional([Value::Foreign(Rc::new(data))]),
            )
            .unwrap()
            .to_string()
        })
    }

    #[test]
    fn host_indexing_in_predicates_runs_only_when_reached_and_once_per_operand() {
        let text = r#"
let calls:[int]=[]
fn record(i:int) {calls.append(i)}
fn sample(data:any)->any {
    let flags=[i==0 || 0<data[i]<3 for i in range(5)]
    let more=collect(0<=i<data[i] for i in [-3,-1,0,1])
    (flags,more,calls)
}
(record,sample)
"#;
        assert_eq!(
            with_host_rows(text),
            "([true, true, true, false, false], [false, false, false, false], [1, 2, 3, 4, 0, 1])"
        );
    }

    #[test]
    fn a_host_iterator_observes_each_commit_and_can_replace_the_live_arrays() {
        let text = r#"
let xs=[1,2,3]
let ys=[10,20,30]
let total=0
let history:[int]=[]
fn prepare(i:int) {
    history.append(total)
    if i==1 {xs=[5,6,7]; ys[1]=2; total+=100}
    if i==2 {ys=[9,9,4]; xs[2]=-2}
}
fn fold(rows:any)->(int,[int]) {
    for i in rows {total+=xs[i]*ys[i]}
    (total,history)
}
(prepare,fold)
"#;
        assert_eq!(with_host_rows(text), "(114, [0, 10, 122, 114])");
    }

    #[test]
    fn indexed_rows_do_not_observe_an_invalid_read_skipped_by_the_filter() {
        check(
            r#"
let xs=[3,5]
let ys=(7,11)
let indices=[-9223372036854775808,-2,-1,0,1,2,9223372036854775807]
let a=[xs[i]*ys[i] for i in indices if i>=-2 if i<2]
let b=collect(ys[i] for i in indices if i>=0 if i<2)
(a,b)
"#,
            "([21, 55, 21, 55], [7, 11])",
        );
    }

    #[test]
    fn a_suspended_lookup_rechecks_its_container_kind_length_and_filter() {
        check(
            r#"
let data:any=[1,2,3]
let limit=3
let bias=1
let g=(data[i]+bias for i in [-2,2,0,1,2,-1] if i<limit)
let a=g.next()
data=(10.5,20.5,30.5)
bias=0
let b=g.next()
data={0:7}
bias=3
let c=g.next()
data=[2,4]
limit=2
(a,b,c,collect(g))
"#,
            "(Some(3), Some(30.5), Some(10), [7, 7])",
        );
        failure(
            "let xs=[2,3]; let it=iter([0,1,0]); let g=(xs[j] for j in it); g.next(); xs.clear(); g.next()",
            "array index out of bounds",
            "j",
            "(g.next(),it.next())",
            "(None, Some(0))",
        );
    }

    #[test]
    fn direct_stores_cross_heap_and_scalar_values_on_one_stream() {
        check(
            r#"
let target:any=0
let observed:[any]=[]
fn feed(v:any)->any {observed.append(target); v}
for v in (feed(n) for n in [1,[2,3],4,5.5]) {target=v}
(observed,target)
"#,
            "([0, 1, [2, 3], 4], 5.5)",
        );
    }

    #[test]
    fn out_of_bounds_rows_raise_diagnostics_at_the_index_expression() {
        for index in ["2", "-3", "-9223372036854775808", "9223372036854775807"] {
            let text = format!(
                "let xs=[1,3]; let items=iter([0,-1,{index},1]); let total=5; for i in items {{total+=xs[i]}}"
            );
            failure(
                &text,
                "array index out of bounds",
                "i",
                "(total,items.next())",
                "(9, Some(1))",
            );
        }
        failure(
            "let xs=(7,11); let items=iter([-1,2,0]); let total=1; for i in items {total+=xs[i]}",
            "tuple index out of bounds",
            "i",
            "(total,items.next())",
            "(12, Some(0))",
        );
    }

    #[test]
    fn failed_reductions_keep_prior_stores_and_consume_only_the_failing_row() {
        // The left division must still fail before evaluating xs[1].
        failure(
            "let xs=[2]; let ys=[4,0]; let it=iter([0,1,0]); let total=0; for i in it {total+=12/ys[i]+xs[i]}",
            "division by zero",
            "12/ys[i]",
            "(total,it.next())",
            "(5, Some(0))",
        );
        failure(
            "let items=iter([1,1,1,4]); let total=9223372036854775805; for x in items {total+=x}",
            "integer overflow",
            "total+=x",
            "(total,items.next())",
            "(9223372036854775807, Some(4))",
        );
        failure(
            "let items:any=iter([1,2,3.5,4]); let total:int=40; for x in items {total+=x}",
            "expected int, found float",
            "total+=x",
            "(total,items.next())",
            "(43, Some(4))",
        );
        failure(
            "let items=iter([2,0,5]); let total=0; fn fold() {for n in items {total+=12/n}}; fold()",
            "division by zero",
            "12/n",
            "(total,items.next())",
            "(6, Some(5))",
        );
    }
}

#[test]
fn helper_plans_convert_parameters_and_results_without_changing_source_slots() {
    check(
        r#"
fn half(x:float)->float: x / 2
fn widen(n:int)->float: n
fn keep(n:int)->bool: n % 2 == 1
let values=[1,3,5,7]
let total=0.0
for i in range(4) { total += half(values[i]) }
let halves=collect(widen(n) / 2 for n in values if keep(n))
let rounded=[n/2 for n in values]
assert(halves == [0.5,1.5,2.5,3.5])
assert([half(half(n)) for n in values] == [0.25,0.75,1.25,1.75])
assert(total==8.0)
rounded
"#,
        "[0, 1, 2, 3]",
    );
    check(
        r#"
fn once(x:int)->int: x+1
fn twice(x:int)->int: x*2
let f:any=once
let pending=(f(n) for n in range(1,5))
let first=pending.next()
f=twice
(first,collect(pending))
"#,
        "(Some(2), [4, 6, 8])",
    );
}

#[test]
fn helper_guard_failures_do_not_lose_prior_updates_or_replay_the_source() {
    failure(
        "fn div(n:int)->int:12 / n; let it=iter([2,3,0,7]); let total=0; for n in it {total+=div(n)}",
        "division by zero",
        "12 / n",
        "(total,it.next())",
        "(10, Some(7))",
    );
    failure(
        "fn twice(x:int)->int:x * 2; let it=iter([1,9223372036854775807,4]); collect(twice(n) for n in it)",
        "integer overflow",
        "x * 2",
        "it.next()",
        "Some(4)",
    );
    check(
        r#"
let visits=0
fn observe(n:int)->int { visits+=1; n }
let total=0
for i in range(6) { total+=observe(i) }
let out=[observe(x) for x in range(3)]
(total,visits,out)
"#,
        "(15, 9, [0, 1, 2])",
    );
}

#[test]
fn conditional_helpers_and_inline_arms_are_lazy_across_rows_and_aggregates() {
    check(
        r#"
fn clip(n:float)->float: if n>2:2 else if n<0:0 else:n
fn safe(n:float)->float { if n==0 {return 0}; return 1/n }
fn choose(n:int)->int {if n<0 {return 0} else {return n}}
fn positive(n:int)->bool: if n<=0:false else:true
let data=[-2,0,1,2,3]
let mapped=[clip(n) for n in data]
let pairs=[(n, (if n==0: 7 else: 12/n)) for n in data]
assert(mapped==[0,0,1,2,2] && pairs[1]==(0,7))
assert(collect(safe(clip(n)) for n in data)==[0,0,1,0.5,0.5])
assert(sum(choose(n) for n in data if 0<choose(n)<3)==3)
assert(collect(n for n in data if !positive(n))==[-2,0])
let total=0.0
for n in data {total+=safe(clip(n))}
assert(total==2.0)
let threshold=1
let pending=((if n<threshold:0 else:n) for n in [1,2,4])
let first=pending.next()
threshold=3
(first,collect(pending))
"#,
        "(Some(1), [0, 4])",
    );
}

#[test]
fn conditional_misses_keep_operand_sites_and_never_pull_twice() {
    failure(
        "fn safe(n:int)->int: if n<0:0 else:12/n; let it=iter([-1,3,0,5]); let total=0; for n in it {total+=safe(n)}",
        "division by zero",
        "12/n",
        "(total,it.next())",
        "(4, Some(5))",
    );
    failure(
        "let it=iter([0,9223372036854775807,4]); sum((if n==0:0 else:n*n) for n in it)",
        "integer overflow",
        "n*n",
        "it.next()",
        "Some(4)",
    );
    failure(
        "fn f(n:int)->int: if n==0:1 else:n; let xs:[any]=[0,true,4]; let it=iter(xs); collect(f(x) for x in it)",
        "expected int, found bool",
        "x",
        "it.next()",
        "Some(4)",
    );
    check(
        r#"
let hits=0
fn visit(n:int)->int { if n<=0 {return 0}; hits++; n }
let selected=[visit(n) for n in [-1,0,2,3]]
let masked=[(if n<0 {hits++; n} else:0) for n in [-1,0,2]]
(selected,masked,hits)
"#,
        "([0, 0, 2, 3], [-1, 0, 0], 3)",
    );
}

#[test]
fn method_dispatch_reloads_bindings_between_pulls_and_preserves_saved_receivers() {
    check(
        r#"
class Linear {
    let w:int=2
    fn apply(x:int, /, *, bias:int=3)->int: x*self.w+bias
    fn accept(x:int)->bool: x<self.w
}
class Shift {fn apply(x:int, /, *, bias:int=3)->int: x-bias}
let layer:any=Linear()
let saved:any=layer.apply
let rows=((layer.apply(n),saved(n,bias:0)) for n in range(1,6))
let one=rows.next()
layer.w=4
let two=rows.next()
layer=Shift()
let three=rows.next()
saved=layer.apply
let four=rows.next()
layer=Linear()
let five=rows.next()
(one,two,three,four,five,[layer.apply(i) for i in range(5) if layer.accept(i)])
"#,
        "(Some((5, 2)), Some((11, 8)), Some((0, 12)), Some((1, 4)), Some((13, 5)), [3, 5])",
    );
    check(
        r#"
fn create(start:int)->any {
    if start<0 {
        class Inner {let w=start; fn score(n:int)->int:self.w*n}
        return Inner()
    }
    class Inner {let w=start; fn score(n:int)->int:self.w+n}
    Inner()
}
let obj=create(3)
let rows=(obj.score(i) for i in range(1,5))
let first=rows.next()
let key=&obj.w
*key=7
let second=rows.next()
obj=create(-11)
(first,second,rows.next(),rows.next())
"#,
        "(Some(4), Some(9), Some(-33), Some(-44))",
    );
    check(
        r#"
class Layer {
    let k=1
    fn apply(n:int)->int: self.k*n
}
let layer=Layer()
class Cursor {let i=0}
impl Iterator<int> for Cursor {
    fn next()->Option<int> {
        self.i++
        layer.k=self.i
        if self.i<=4: Some(self.i) else: None
    }
}
let total:int=0
for n in Cursor() {total+=layer.apply(n)}
(total,layer.k)
"#,
        "(30, 5)",
    );
}

#[test]
fn projected_defaults_retain_parameter_slots_and_side_effects() {
    check(
        r#"
let counter=0
fn encode(x:int=1, /, y:int=2, *, z:int=3)->int: if x<0:0 else:x*100+y*10+z
fn plus(x:int,b:int=counter++)->int:x+b
let a=[encode(z:n) for n in range(3)]
let b=[encode(n,z:1) for n in range(3)]
let c=[plus(n) for n in range(3)]
(a,b,c,counter)
"#,
        "([120, 121, 122], [21, 121, 221], [0, 2, 4], 3)",
    );
    failure(
        "class A {let n=12; fn calc(d:int)->int:self.n/d}; let a=A(); let it=iter([3,0,8]); let g=(a.calc(x) for x in it); let first=g.next(); g.next()",
        "division by zero",
        "self.n/d",
        "(first,g.next(),it.next())",
        "(Some(4), None, Some(8))",
    );
}

#[test]
fn text_rows_share_unicode_rules_and_preserve_filters_and_lazy_consumption() {
    check(
        r#"
let labels = ["  GinGer Cat ","ß", " ÉLAN ", "Zoo", "ς", "İ"]
let clean = [s.strip().lower().replace(" ", "_") for s in labels]
assert(clean == ["ginger_cat", "ß", "élan", "zoo", "ς", "i̇"])
assert([s.upper() for s in labels if s.contains("ß")] == ["SS"])
assert([s for s in labels if s.strip().startswith("É") if s.strip().lower().endswith("n")] == [" ÉLAN "])
assert([s.replace("", "-") for s in ["hi",""]] == ["-h-i-", "-"])
let shared = iter(labels)
let flags = (s.lower().contains("z") for s in shared)
assert(any_of(flags))
assert(next(shared) == "ς")
assert(collect(flags) == [false])
true
"#,
        "true",
    );
}

#[test]
fn dynamic_text_methods_and_nonliteral_operands_dispatch_once_per_row() {
    check(
        r#"
let calls = 0
class Mapper {
    fn upper()->str { calls+=1; "marker" }
}
let rows:[any] = ["a",Mapper(),"b"]
let result = [s.upper() for s in rows]
assert(result == ["A","marker","B"] && calls == 1)
fn suffix()->str {calls+=1; "!"}
assert([s.replace("a",suffix()) for s in ["a","b","aa"]] == ["!","b","!!"])
calls
"#,
        "4",
    );
}

#[test]
fn short_circuit_consumers_only_insert_the_keys_they_pull() {
    check(
        r#"
let seen:dict<int,bool> = {}
let keys = iter(range(7))
let hits = (seen.setdefault(k,true) for k in keys)
assert(seen.len()==0 && any_of(hits))
assert(seen.keys()==[0] && next(keys)==1)
assert(any_of(hits))
assert(seen.keys()==[0,2] && next(keys)==3)
let ids:dict<str,int>={}
let stream = (ids.setdefault(w,ids.len()) for w in ["a","b","b","c"])
assert(next(stream)==0)
ids={"a":5,"b":7}
assert(collect(stream)==[7,7,2])
ids.len()
"#,
        "3",
    );
}
