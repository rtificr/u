use u_project::format_source;

#[test]
fn generator_markers_and_yields_are_contextual() {
    let input = r#"pub fn*pairs <T>(x:T)->Iterator<(T,T)>{
yield(x,x)
yield x,x
}
class Counter{}
impl fn*(n:int)->Iterator<int> for Counter{
yield-1
yield from[0,n]
}
fn* samples()->Iterator<any>{
yield;yield [1,-2]
yield {"score":1}
yield from("ok")
}
fn yield(from:int)->int:from*-1
let saved=yield (2)
let ordinary=from [0]+object.fn*2
"#;
    let expected = r#"pub fn* pairs<T>(x: T) -> Iterator<(T, T)> {
    yield (x, x)
    yield x, x
}
class Counter {}
impl fn*(n: int) -> Iterator<int> for Counter {
    yield -1
    yield from [0, n]
}
fn* samples() -> Iterator<any> {
    yield; yield [1, -2]
    yield {"score": 1}
    yield from ("ok")
}
fn yield(from: int) -> int: from * -1
let saved = yield(2)
let ordinary = from[0] + object.fn * 2
"#;
    u_syntax::parse("generator.u", input).unwrap();
    let formatted = format_source(input, "    ").unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(format_source(&formatted, "    ").unwrap(), formatted);
    u_syntax::parse("generator.u", &formatted).unwrap();
}

#[test]
fn a_broken_statement_does_not_reformat_neighboring_yields_as_calls() {
    let input = r#"fn* rows()->Iterator<any>{
let broken=;
fn yield(x:int)->int:if x>0 {yield (x-1)}
else:0
yield(yield(3))
yield from[1,-2]
yield |x|x+1
let f=||{yield (4)}
yield {"n":f()}
yield(a<b>c)
yield |xs:Array<int>|xs[0]
}
yield (5)
"#;
    let expected = r#"fn* rows() -> Iterator<any> {
    let broken =;
    fn yield(x: int) -> int: if x > 0 { yield(x - 1) }
    else: 0
    yield (yield(3))
    yield from [1, -2]
    yield |x| x + 1
    let f = || { yield(4) }
    yield {"n": f()}
    yield (a < b > c)
    yield |xs: Array<int>| xs[0]
}
yield(5)
"#;
    assert!(u_syntax::parse("draft.u", input).is_err());
    let formatted = format_source(input, "    ").unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(format_source(&formatted, "    ").unwrap(), expected);
}

#[test]
fn formats_grouped_context_managers_without_merging_their_bindings() {
    let input =
        "with(\nctx(1)as x,\nnext(x)as(first,... rest),\nquiet(),\n){\nlog(x,first,rest)\n}\n";
    let expected = r#"with (
    ctx(1) as x,
    next(x) as (first, ...rest),
    quiet(),
) {
    log(x, first, rest)
}
"#;
    let formatted = format_source(input, "    ").unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(format_source(&formatted, "    ").unwrap(), expected);
    u_syntax::parse("group.u", &formatted).unwrap();
}

#[test]
fn formats_rest_bindings_without_altering_member_or_expansion_syntax() {
    let input = r#"let...prefix,last=shape
const (head,... body,end)=coords
for... lead,tail in rows{
let (...items,)=tail
emit(...items)
}
with mgr as... start,stop{}
let xs=[x for... x,_ in rows]
let level=obj.for.as.class
"#;
    let expected = r#"let ...prefix, last = shape
const (head, ...body, end) = coords
for ...lead, tail in rows {
    let (...items,) = tail
    emit(...items)
}
with mgr as ...start, stop {}
let xs = [x for ...x, _ in rows]
let level = obj.for.as.class
"#;
    u_syntax::parse("rest.u", input).unwrap();
    let formatted = format_source(input, "    ").unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(format_source(&formatted, "    ").unwrap(), expected);
    u_syntax::parse("rest.u", &formatted).unwrap();
}

#[test]
fn formats_binding_and_expansion_syntax_idempotently() {
    let source = r#"fn train(x:int,y:int=x+1)->int{
for (i,row) in data{
if i==0:continue
row[-1]+=apply(...xs,...:opts)
}
with model.eval() as ctx{
print(ctx.class(continue:true))
}
[x*y for x in [2,3] if x>0][-1]
}
"#;
    let formatted = format_source(source, "    ").unwrap();
    let expected = r#"fn train(x: int, y: int = x + 1) -> int {
    for (i, row) in data {
        if i == 0: continue
        row[-1] += apply(...xs, ...: opts)
    }
    with model.eval() as ctx {
        print(ctx.class(continue: true))
    }
    [x * y for x in [2, 3] if x > 0][-1]
}
"#;
    assert_eq!(formatted, expected);
    assert_eq!(format_source(expected, "    ").unwrap(), expected);
    u_syntax::parse("workflow.u", expected).unwrap();
}

#[test]
fn indents_multiline_chains_but_distinguishes_ellipsis() {
    let input = "fn f(x:any)->any {\nx\n.reshape(\n...shape,\n)\n.class[...,-1]\n.to(\nopts(\n...:kw,\n),\n)\n}\n";
    let expected = r#"fn f(x: any) -> any {
    x
        .reshape(
            ...shape,
        )
        .class[..., -1]
        .to(
            opts(
                ...: kw,
            ),
        )
}
"#;
    let actual = format_source(input, "    ").unwrap();
    assert_eq!(actual, expected);
    assert_eq!(format_source(&actual, "    ").unwrap(), expected);
    u_syntax::parse("tensor.u", expected).unwrap();
}

#[test]
fn debug_fields_comments_and_multiline_text_are_protected() {
    let literal = "f\"💡{{{ x+  1  = :04}}} {f\"{metrics[\"loss\"]:.3f}\"}\r\n   # literal  \n { \n x # } ignored\n}  \"";
    let src = format!("fn log(){{\nlet s={literal}+\"!\"\nprint(s) # keep\n}}\n");
    let expected = format!("fn log() {{\n    let s = {literal} + \"!\"\n    print(s) # keep\n}}\n");
    let formatted = format_source(&src, "    ").unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(format_source(&formatted, "    ").unwrap(), formatted);
    u_syntax::parse("log.u", &formatted).unwrap();
}

#[test]
fn comparison_spacing_preserves_grouping_shifts_and_generic_annotations() {
    let input = r#"fn bound<T>(x:Array<Array<T>>,a:int,b:int,c:int)->bool{
let test=a<b>c&&a<=b!=c
let ok=(a<b)==(b>c)
let shifted=-1<a<<1<=b>>2
let member=a<b not in[1,2] ==[3]
let masks=a<b|c>=-1
let items:Array<Array<int>>=[[1]]
a < b > (c+1)
}
"#;
    let expected = r#"fn bound<T>(x: Array<Array<T>>, a: int, b: int, c: int) -> bool {
    let test = a < b > c && a <= b != c
    let ok = (a < b) == (b > c)
    let shifted = -1 < a << 1 <= b >> 2
    let member = a < b not in [1, 2] == [3]
    let masks = a < b | c >= -1
    let items: Array<Array<int>>= [[1]]
    a < b > (c + 1)
}
"#;
    u_syntax::parse("compare.u", input).unwrap();
    let formatted = format_source(input, "    ").unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(format_source(expected, "    ").unwrap(), expected);
    u_syntax::parse("compare.u", &formatted).unwrap();
}

#[test]
fn formats_membership_without_changing_literals() {
    let source = "let n=1_024\nlet valid=n not in[5,6]&&n in (0,n)\nlet rate=1.0_5e-0_3\n";
    let formatted = format_source(source, "    ").unwrap();
    assert_eq!(
        formatted,
        "let n = 1_024\nlet valid = n not in [5, 6] && n in (0, n)\nlet rate = 1.0_5e-0_3\n"
    );
    assert_eq!(format_source(&formatted, "    ").unwrap(), formatted);
    u_syntax::parse("test.u", &formatted).unwrap();
}

#[test]
fn masks_shifts_and_floor_keep_lambdas_references_and_nested_generics_intact() {
    let source = r#"let xs:Array<Array<int>>=[[2]]
let shared=&xs[0][0]
let combine=|x:int| x&7^4|1
let mask=~combine(*shared)<<2
mask>>=1
mask<<=1
mask//=3
mask&=8
mask^=9
mask|=4
assert((mask>>1)>=(-7//2))
"#;
    let expected = r#"let xs: Array<Array<int>>= [[2]]
let shared = &xs[0][0]
let combine = |x: int| x & 7 ^ 4 | 1
let mask = ~combine(*shared) << 2
mask >>= 1
mask <<= 1
mask //= 3
mask &= 8
mask ^= 9
mask |= 4
assert((mask >> 1) >= (-7 // 2))
"#;
    let actual = format_source(source, "    ").unwrap();
    assert_eq!(actual, expected);
    assert_eq!(format_source(&actual, "    ").unwrap(), actual);
    for text in [source, expected] {
        u_syntax::parse("operators.u", text).unwrap();
    }
}

#[test]
fn lambda_parameter_pipes_stay_distinct_from_binary_operators() {
    let source = r#"let twice=| x |x*2
let combine=|x,y:int|x|y
let pair=|a,b|{a+b}
let test=|a,b|a||b
let zero=||false||true
let both=map(|it|it|1,values)
let curried=|x| |y|x|y
let nested=|a| ||a
let typed=|xs:Array<int>,v,|xs[0]|v
let mixed=mask|bits||flag
let probe=lookup[|x,y:int|x[1:4]|y]
"#;
    let expected = r#"let twice = |x| x * 2
let combine = |x, y: int| x | y
let pair = |a, b| { a + b }
let test = |a, b| a || b
let zero = || false || true
let both = map(|it| it | 1, values)
let curried = |x| |y| x | y
let nested = |a| || a
let typed = |xs: Array<int>, v,| xs[0] | v
let mixed = mask | bits || flag
let probe = lookup[|x, y: int| x[1:4] | y]
"#;
    for text in [source, expected] {
        u_syntax::parse("lambda.u", text).unwrap();
        assert_eq!(format_source(text, "    ").unwrap(), expected);
    }
}

#[test]
fn raw_and_multiline_prompts_keep_their_exact_spelling_and_bytes() {
    let strings = [
        "'single \\' # }}'",
        "R'\\w+\\s+\\d{2}'",
        "r\"C:\\Users\\example\\new\"",
        "'''line one  \r\n     # } ])\r\nline 'two'  '''",
        "\"\"\"answer: \"72\"\n\n  :quit   \nend\"\"\"",
        "rf'''^{{row}}\\s+{ 1+2 = }  \r\n  {f'{3:02}'}\\d'''",
        "Fr\"\"\"{f\"nested {6*7}\"} # [\n{{literal}}\n\"\"\"",
    ];
    for literal in strings {
        let src = format!("if true {{\r\nlet   value={literal}\r\nprint(value)\r\n}}\r\n");
        let expected = format!("if true {{\n    let value = {literal}\n    print(value)\n}}\n");
        let rendered =
            u_project::format_source(&src, "    ").unwrap_or_else(|e| panic!("{e}: {literal}"));
        assert_eq!(rendered, expected, "{literal}");
        assert_eq!(
            u_project::format_source(&rendered, "    ").unwrap(),
            rendered
        );
        u_syntax::parse("prompt.u", &rendered).unwrap_or_else(|e| panic!("{e}: {literal}"));
    }
}

#[test]
fn bare_tuple_statements_keep_rest_targets_separate_from_member_continuations() {
    let source = r#"fn rotate(x:int,y:int)->(int,int){
let pair=x,y
(x,y)=pair
x,y=y,x # swap
...prefix,last=source
.values()
if enabled{..._,end=items;...prefix,last=pair}
(x,(y,...more))=row
pair=x,y
return x,y
}
"#;
    let expected = r#"fn rotate(x: int, y: int) -> (int, int) {
    let pair = x, y
    (x, y) = pair
    x, y = y, x # swap
    ...prefix, last = source
        .values()
    if enabled { ..._, end = items; ...prefix, last = pair }
    (x, (y, ...more)) = row
    pair = x, y
    return x, y
}
"#;
    u_syntax::parse("rotate.u", source).unwrap();
    let formatted = format_source(source, "    ").unwrap();
    assert_eq!(formatted, expected);
    assert_eq!(format_source(&formatted, "    ").unwrap(), formatted);
    u_syntax::parse("rotate.u", &formatted).unwrap();
}

#[test]
fn qualified_calls_keep_double_colons_and_labels_distinct() {
    let input = "let size=Array :: len(xs)\nlet partial=apply(str::len,key:Option :: Some(2))\nlet part=xs[start::step]\nlet value=match x { Option :: Some(k):k; Option::None:0 }\n";
    let formatted = format_source(input, "    ").unwrap();
    assert_eq!(
        formatted,
        "let size = Array::len(xs)\nlet partial = apply(str::len, key: Option::Some(2))\nlet part = xs[start::step]\nlet value = match x { Option::Some(k): k; Option::None: 0 }\n"
    );
    assert_eq!(format_source(&formatted, "    ").unwrap(), formatted);
    u_syntax::parse("qualified.u", &formatted).unwrap();
}
