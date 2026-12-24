//! Batch width never changes the type of a batch, including its short tail.
use std::collections::HashMap;
use u_types::Analysis;

fn analyze(text: &str) -> Analysis {
    let ast = u_syntax::parse("batch.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    u_types::analyze(&ast, "batch.u", text, &[], &HashMap::new())
}

#[test]
fn batches_keep_the_input_element_type_through_aliases_spreads_and_callbacks() {
    for (text, expected) in [
        ("batched(range(5), 2)", "Iterator<[int]>"),
        ("batched([true], n: 1, strict: true)", "Iterator<[bool]>"),
        ("batched(n:2, items:\"abc\")", "Iterator<[str]>"),
        ("batched({\"id\":1},2)", "Iterator<[(str, int)]>"),
        (
            "let groups=batched; collect(groups([[1.0]],2))",
            "[[[float]]]",
        ),
        (
            "let f=batched; f(...([1],2),...:{\"strict\":true})",
            "Iterator<[int]>",
        ),
        (
            "let kw={\"strict\":true}; batched([1],2,...:kw)",
            "Iterator<[int]>",
        ),
        ("batched(zip([1],\"ab\"), 3)", "Iterator<[(int, str)]>"),
        (
            "[row[0] for row in batched((i>1 for i in range(4)),2)]",
            "[bool]",
        ),
        ("use host; batched(host.inputs,2)", "Iterator<[any]>"),
        (
            "class Rows {}; impl Iterator<int> for Rows {fn next()->Option<int>:None}; batched(Rows(), 4)",
            "Iterator<[int]>",
        ),
        (
            "let f:fn(str,int)->Iterator<[str]>=batched; f(\"abc\",2)",
            "Iterator<[str]>",
        ),
        (
            "fn train(f:fn([int],int)->Iterator<[int]>)->[[int]]:collect(f([1],2)); train(batched)",
            "[[int]]",
        ),
        (
            "fn local()->int {fn batched(n:int)->int:n; batched(5)}; local()",
            "int",
        ),
    ] {
        let info = analyze(text);
        assert!(info.errors.is_empty(), "{text}\n{:?}", info.errors);
        let ty = &info.expr_types.last().unwrap().1;
        assert_eq!(ty.to_string(), expected, "{text}");
    }
}

#[test]
fn invalid_input_width_and_options_fail_at_the_call_site() {
    for (text, message) in [
        ("batched(1,2)", "not iterable"),
        ("batched([1])", "missing required argument `n`"),
        ("batched(n:2)", "missing required argument `items`"),
        ("batched([1],true)", "expected type int"),
        ("batched([1],n:2.5)", "expected type int"),
        ("batched([1],2,true)", "keyword-only"),
        ("let f=batched; f([1],2,strict:1)", "expected type bool"),
        ("batched([1],2,drop:true)", "unknown named"),
        ("batched([1],2,n:1)", "supplied more than once"),
        ("batched(...([1],2,false))", "keyword-only"),
        ("batched([1],2,...:{\"strict\":1})", "expected type bool"),
        (
            "let flags={\"strict\":0}; batched([1],2,...:flags)",
            "expected type bool",
        ),
        (
            "let f:fn([int])->Iterator<[int]>=batched",
            "positional callback",
        ),
        (
            "let f:fn(int,int)->Iterator<[int]>=batched",
            "positional callback",
        ),
        (
            "let f:fn([int],int,bool)->Iterator<[int]>=batched",
            "positional callback",
        ),
        ("let x:Iterator<[str]>=batched([1],1)", "expected type"),
    ] {
        let info = analyze(text);
        assert!(
            info.errors.iter().any(|e| e.message.contains(message)),
            "{text}\nexpected {message}, got {:?}",
            info.errors
        );
    }
}
