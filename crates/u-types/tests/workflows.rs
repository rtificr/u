//! Type and control flow contracts for iterable, binding and call syntax.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn check(source: &str) -> Analysis {
    let p = u_syntax::parse("workflow.u", source)
        .unwrap_or_else(|error| panic!("{} at {} in {source}", error, error.span.offset()));
    u_types::analyze(&p, "workflow.u", source, &[], &HashMap::new())
}
fn ok(source: &str) -> Analysis {
    let result = check(source);
    assert!(result.errors.is_empty(), "{:?}\n{source}", result.errors);
    result
}
fn result(source: &str) -> Type {
    ok(source).expr_types.pop().unwrap().1
}
fn bad(source: &str, reason: &str) {
    let result = check(source);
    assert!(
        result
            .errors
            .iter()
            .any(|error| error.message.contains(reason)),
        "wanted {reason:?}, got {:?}\n{source}",
        result.errors
    );
}

#[test]
fn array_ordering_checks_bound_methods_keywords_and_key_results() {
    for (method, expected) in [
        ("sort", "()"),
        ("as_sorted", "[(int, str)]"),
        ("to_sorted", "[(int, str)]"),
        ("is_sorted", "bool"),
    ] {
        let source = format!(
            r#"let rows=[(2,"b"),(1,"a")]
            let order=rows.{method}
            order(reverse:true, key:|row|row[1].to_lowercase())"#
        );
        let checked = ok(&source);
        let start = source.find("|row|").unwrap() + 1;
        assert!(
            checked
                .expr_types
                .contains(&(start..start + 3, Type::Tuple(vec![Type::Int, Type::Str])))
        );
        assert_eq!(checked.expr_types.last().unwrap().1.to_string(), expected);
        ok(&format!(
            r#"let f=[[[1]].{method}]; f[0](...:{{"key":len}})"#
        ));
        ok(&format!(
            "let xs:any=[1]; xs.{method}(key:|n|n,reverse:true)"
        ));
        for (arguments, reason) in [
            ("true", "keyword-only"),
            ("reverse:1", "expected type bool"),
            ("key:len", "len key"),
            ("key:|n|[n]", "ordering key"),
            ("key:|n|n.upper()", "no member"),
            (r#"...:{"reverse":false,"key":|n|n.upper()}"#, "no member"),
            (r#"...:{"key":|n|[n]}"#, "ordering key"),
            ("key:|x:int,y:int|x", "expected type"),
            ("extra:true", "unknown named argument"),
            ("reverse:true,reverse:false", "duplicate named argument"),
        ] {
            bad(&format!("let f=[1].{method}; f({arguments})"), reason);
        }
        for items in ["[[1]]", "[true, 1]"] {
            bad(&format!("{items}.{method}()"), "key");
        }
    }
    ok(r#"
        let order:fn()->[int]=[2,1].to_sorted
        let check:fn()->bool=[false,true].is_sorted
        let sort:fn()->()=["b","a"].sort
        let xs:[any]=[]
        let dynamic:[any]=xs.as_sorted(key:|x:int|x)
        let opts:dict<str,any>={"key":len}
        [[1]].sort(...:opts)
        fn sorted_by<T>(xs:[T], key:fn(T)->int)->[T]:xs.to_sorted(key:key)
        class Other { fn sort(value:int)->int:value }
        Other().sort(value:3)
    "#);
    bad("let f:fn()->bool=[[1]].is_sorted", "positional callback");
    bad("let f:fn(bool)->()=[1].sort", "positional callback");
    bad("[1].as_sorted(key:|x:str|x)", "expected type");
    bad("sorted([1],key:len)", "len key");
    bad(r#"sorted([1],...:{"key":|n|n.upper()})"#, "no member");
    ok(r#"
        let words = ["A", "b"]
        words.sort(...:{"key":|x|x.lower(),"reverse":true})
        sorted([1],...:{"key":|unused|unused.upper(), "key":|n|-n})
    "#);
}

#[test]
fn collection_views_preserve_native_element_places_and_bound_signatures() {
    ok(r#"
        let numbers: [int] = [2, 1]
        let order: fn() -> [int] = numbers.as_sorted
        let ordered = order()
        ordered[0] = 9
        numbers[1] += ordered[0]
        let backwards: fn() -> [int] = ordered.as_reversed
        let slot: &int = &backwards()[0]
        *slot += 2

        let counts: dict<str, int> = {"a": 1}
        let values: fn() -> [int] = counts.as_values
        let pairs: fn() -> [(str, int)] = counts.as_items
        values().as_sorted()[0]++
        let item: (str, int) = pairs()[0]
        let id: str = pairs()[0][0]
        let count: int = pairs()[0][1]
        let annotated: [int] = counts.as_values()
        annotated[0] += 1
        let view = numbers.as_reversed().as_sorted()
        let copies: [int] = view.to_reversed().to_sorted()
    "#);
    for source in [
        r#"let slots = [2, 1].as_sorted(); slots[0] = "x""#,
        r#"let rows: [int] = [2, 1]; rows.as_reversed()[0] = "x""#,
        r#"let d: dict<str, int> = {"x": 1}; d.as_values()[0] = "x""#,
    ] {
        bad(source, "expected type int, found type str");
    }
    bad(
        r#"let d = {"x": 1}; d.as_items()[0] = ("x", "bad")"#,
        "expected type (str, int), found type (str, str)",
    );
    bad("let refs: [&int] = [2, 1].as_sorted()", "found type [int]");
}

#[test]
fn collection_views_keep_stored_callable_defaults_and_keyword_contracts() {
    let source = r#"
        fn named(*, value: int = 2) -> int: value
        let functions = {"x": named}
        let view = functions.as_values().as_reversed()
        let first: int = view[0]()
        let second: int = view[0](value: 3)
        let third: int = functions.as_items()[0][1](value: 4)
        let entry = &view[0]
        let fourth: int = (*entry)(value: 5)
    "#;
    ok(source);
    bad(&format!("{source}\nview[0](3)"), "keyword-only");
    bad(
        &format!("{source}\nfn other(*, x: int = 1) -> int: x\nview[0] = other"),
        "assignment changes a callable's keyword label",
    );
}

#[test]
fn snake_case_library_methods_preserve_generic_receivers_and_legacy_calls() {
    ok(r#"
        let xs=[1,2]
        let copied:[int]=xs.shallow_copy().as_reversed().deep_copy().to_reversed()
        let found:Option<int>=xs.find_index(2)
        let index:int=xs.index_of(1)
        let item:int=xs.get_option(0).unwrap_or(0)
        let removed:int=xs.remove_at(0)
        let absent:bool=xs.remove_at_option(9).is_none()
        let present:bool=xs.pop_option().is_some()
        let legacy:bool=xs.popOption().isNone()
        let d={"a":xs}
        let clone:dict<str,[int]>=d.shallow_copy().deep_copy()
        let keys:[str]=d.to_keys()
        let values:[[int]]=d.as_values()+d.to_values()
        let pairs:[(str,[int])]=d.as_items()+d.to_items()
        let get:fn(str,[int])->[int]=d.get_or
        let insert=d.get_or_insert
        let result:[int]=insert("b",get("a",[0]))
        let removed_value:Option<[int]>=d.remove_option("a")
        let value:Option<[int]>=d.get_option("b").or_else(||Some([0]))
        let text:str=" hi ".to_trimmed().to_uppercase().to_lowercase().to_replaced("h","H")
        let lines:[str]=text.split_lines()
        let test:bool=d.contains_key("b") && text.starts_with("H") && text.ends_with("i")
        let empty:bool=d.is_empty() || xs.is_empty() || text.is_empty()
        let status:Result<int,str>=Ok(1)
        let mapped:Result<int,int>=status.map_err(|e|e.len())
        let number:int=mapped.and_then(|x|Ok(x+1)).unwrap_or(0)
        let success:bool=status.is_ok() && !status.is_err()
        let old:bool=status.isOk() && !status.isErr()
    "#);
    for method in ["get_or", "get_or_insert"] {
        for (args, reason) in [
            ("1", "arguments"),
            ("1,default:2", "positional"),
            ("1,false", "expected type int"),
            ("[],2", "dictionary keys"),
        ] {
            bad(
                &format!("let d:dict<any,int>={{}}; d.{method}({args})"),
                reason,
            );
        }
    }
    bad("[1].remove_at(false)", "expected type int");
    bad("[1].get_option(1.5)", "expected type int");
    bad(r#"[1].find_index("a")"#, "expected type int");
    bad(r#"{"a":1}.contains_key(1)"#, "expected type str");
}

#[test]
fn rest_bindings_use_exact_literal_and_tuple_slots() {
    let source = r#"let batch, ...spatial, channels = [1,"width",true,3]
(batch, spatial, channels)"#;
    let checked = ok(source);
    let middle = Type::Array(Box::new(Type::Union(vec![Type::Str, Type::Bool])));
    let pos = source.find("spatial").unwrap();
    assert!(checked.expr_types.contains(&(pos..pos + 7, middle.clone())));
    assert_eq!(
        checked.expr_types.last().unwrap().1,
        Type::Tuple(vec![Type::Int, middle, Type::Int])
    );
    let expected = Type::Array(Box::new(Type::Str));
    for source in [
        r#"let a,...r,b=(1,"x","y",false); r"#,
        r#"let ...r,b=["x","y",false]; r"#,
        r#"let a,...r=[1,"x","y"]; r"#,
        r#"let row=if true:(1,false) else:(2,"x",true); let a,...r,b=row; r"#,
        r#"let row=if true:(1,"x",true) else:(2,"x","y",false); let a,...r,b=row; r"#,
    ] {
        assert_eq!(result(source), expected, "{source}");
    }
    assert_eq!(
        result("let a,...r,b=(1,2); r"),
        Type::Array(Box::new(Type::Any))
    );
    assert_eq!(
        result("let (...r,)=[]; r"),
        Type::Array(Box::new(Type::Any))
    );
    ok(r#"let a,...r,(x,...mid,end) = [1,true,[2.5, "x", 7]]
let prefix:int=a
let values:[bool]=r
let inner:[str]=mid
let suffix:int=end"#);
    ok("fn f(x:int, /, *, scale:int=2)->int:x*scale; let ...more, last=(1,2,f); last(2)");
    bad(
        "fn f(x:int, /)->int:x; let ...more, last=(1,f); last(x:1)",
        "positional-only",
    );
    bad("let first,...rest,last=(1,)", "at least 2");
    bad("let ...rest,a,b=[1]", "at least 2");
    bad(
        "let row=if true:(1,) else:(1,2,3); let head,...r,end=row",
        "at least 2",
    );
    bad("let (...r,)=()", "not iterable");
    bad("let a,...r,b=42", "not iterable");
}

#[test]
fn rest_bindings_keep_iterable_and_scope_contracts() {
    for source in [
        "let a,...r,b=range(6); let tail:[int]=r",
        "let xs=[1,2]; let (...r,)=xs; let tail:[int]=r",
        r#"let a,...r,b="∆αβ"; let tail:[str]=r"#,
        r#"let ...r,last={"a":1,"b":2}; let tail:[(str,int)]=r"#,
        "let (...r,)=range(0); let tail:[int]=r",
        "use host; let dims=host.batch.shape; let n,...inner,c=dims; let middle:[any]=inner",
        "for i,...r,end in [(1,2,3,4)] { let tail:[int]=r }",
        "let batches:[[int]]=[r for head,...r in [[1,2],[3]]]",
        "let batches:Iterator<[int]>=(r for ...r,_ in [[1,2]])",
        "let byID:Dict<int,[int]>={k:v for k,...v in [(1,2,3)]}",
        "use host; with host.ctx() as a,...r { let tail:[any]=r }",
        "let ..._,last=(1,2); let _,..._,end=(1,2,3)",
    ] {
        ok(source);
    }
    bad("const a,...tail=range(3); tail=[3]", "constant");
    bad(
        "let a,...tail=range(3); tail.push(true)",
        "expected type int",
    );
    bad("let ..._,end=(1,2); _", "unknown variable");
    bad(
        "let heads=[x for x,...tail in [[1,2]]]; tail",
        "unknown variable",
    );
    bad(
        "let row=if true:(1,false) else:(2,3,true); let a,...r,t=row; let n:int=t",
        "expected type int",
    );
    let errors = check("let n,...r,c=[missing,absent,unknown]").errors;
    assert_eq!(errors.len(), 3, "{errors:?}");
}

#[test]
fn patterns_project_exact_slots_and_preserve_constraints() {
    let source = r#"let count, (label, _, _) = (1, ("x", true, 0))
        let (n, text) = [count, label]
        const (x, y) = (n, text)
        (x, y)"#;
    let analysis = ok(source);
    assert_eq!(
        analysis.expr_types.last().unwrap().1,
        Type::Tuple(vec![Type::Int, Type::Str])
    );
    assert!(analysis.expr_types.contains(&(4..9, Type::Int)));
    assert!(analysis.expr_types.contains(&(12..17, Type::Str)));
    ok("let (_, _)=(1, 2); let _=3; for _ in [1] { let n:int=_ }");
    ok("let xs=[1,2]; let (x,y)=xs; let n:int=x+y");
    ok("let a,b=if true: (1,2) else: (3,4); let n:int=a+b");
    bad("let (_, _)=(1, 2); _", "unknown");
    bad("let (a,b)=(1,)", "unpacking expects");
    bad("let (a,(b,c))=(1,(2,))", "unpacking expects");
    ok(r#"let (id,(name,n))=(1,["a",2]); let s:str=name; let total:int=id+n"#);
    bad("let a,(b,c)=(1,[2])", "unpacking expects");
    bad("let (a,b)=[1,2,3]", "unpacking expects");
    bad("let a,b=42", "not iterable");
    bad("const (x,y)=(1,2); y+=1", "constant");
    bad(r#"let x,y=(1, "s"); let n:int=y"#, "expected type int");
    bad(
        "let (push, _) = ([1].push, ()); push(value:1)",
        "positional",
    );
}

#[test]
fn generator_scopes_keep_typed_keys_values_and_separate_filters() {
    let source = r#"let label = 1
        let data = {"a": [1,2], "b": [3]}
        for label, values in data {
            let key:str=label
            for n in values { if n==1: continue; if n==2: break }
        }
        let rows = [(label, n) for (label, values) in data
            if len(label)>0 for n in values if n>0 if n<3]
        let still_int:int=label
        rows"#;
    assert_eq!(
        result(source),
        Type::Array(Box::new(Type::Tuple(vec![Type::Str, Type::Int])))
    );
    ok("let xs:[int]=[x for x in [[1]] for x in x]");
    bad("for x, y in [(1,)] {}", "unpacking expects");
    bad("for x in [1] {}; x", "unknown");
    bad("[n for n in [1]]; n", "unknown");
    bad("[n for n in [1] if n]", "expected type bool");
    bad("[n for n in 1]", "not iterable");
    bad("[n for n in [1] if later for later in [true]]", "later");
}

#[test]
fn generator_functions_keep_element_types_across_nested_scopes_and_delegation() {
    let source = r#"
        fn* indexed<T>(xs:[T], start:int=0)->Iterator<(int,T)> {
            for i, item in enumerate(xs, start) {
                if i < 0 { continue }
                yield i, item
            }
        }
        fn* rows(xs:[str])->Iterator<(int,str)> {
            fn limit()->int { return 1 }
            fn* extra()->Iterator<(int,str)> { yield limit(), "last" }
            yield from indexed(xs)
            yield from extra()
            "discarded"
        }
        collect(rows(["first"]))"#;
    assert_eq!(
        result(source),
        Type::Array(Box::new(Type::Tuple(vec![Type::Int, Type::Str])))
    );
    for source in [
        "fn* empty()->Iterator<int> {}",
        "fn* steps()->Iterator<()> { yield; yield (); return }",
        "fn* letters()->Iterator<str> { yield from \"hi\"; yield from (\"a\", \"b\") }",
        "fn* pairs()->Iterator<(str,int)> { yield from {\"x\":1} }",
        "fn* lazy(xs:Iterable<int>)->Iterator<int> { yield from xs }",
        "fn* lazy(xs:any)->Iterator<int> { yield from xs; yield xs }",
        "fn* nums()->Iterator<int> { yield from (i for i in range(3)); yield from [] }",
        "fn* recurse(n:int)->Iterator<int> { if n==0 { return }; yield n; yield from recurse(n-1) }",
        "fn* outer()->Iterator<int> { let f=|| {return 7}; yield f(); if true { return } }",
        "fn* read()->Iterator<int> { let n=try { 1 } except: 0; yield n }",
        "fn* one(x:int)->Iterator<int> { yield x }; let f:fn(int)->Iterator<int>=one",
        "fn* spread<T>(*args:T)->Iterator<T> { yield from args }; let rows:[int]=collect(spread(1,2))",
        "fn* copies<T>(n:T, m:T=n)->Iterator<T> { yield n; yield m }; let v:[str]=collect(copies(\"a\"))",
    ] {
        ok(source);
    }
}

#[test]
fn generator_methods_satisfy_iteration_contracts_and_retain_the_receiver() {
    let source = r#"
        class Batches {
            let items=[1,2,3]
            fn* first(n:int=self.items[0])->Iterator<int> { yield n }
        }
        impl Iterable<int> for Batches {
            fn* iter()->Iterator<int> { yield from self.first(); yield from self.items }
        }
        impl fn*() -> Iterator<int> for Batches { yield from self.iter() }
        fn* read()->Iterator<int> { yield from Batches(); yield from Batches()() }
        collect(read())"#;
    assert_eq!(result(source), Type::Array(Box::new(Type::Int)));
    assert_eq!(
        result(
            r#"
            class Batch<T> {
                let items:[T]=[]
                fn init(xs:[T]) { self.items=xs }
                fn* pairs<U>(tag:U)->Iterator<(U,T)> {
                    for x in self.items { yield tag, x }
                }
            }
            collect(Batch([1]).pairs("train"))"#
        ),
        Type::Array(Box::new(Type::Tuple(vec![Type::Str, Type::Int])))
    );
    ok(r#"
        enum Mode {
            Train Test
            fn* labels(v:Mode)->Iterator<str> {
                match v { Train { yield "train" } Test { yield "test" } }
            }
        }
        let names:[str]=collect(Train.labels())"#);
    bad(
        "class Rows { fn* init()->Iterator<int> { yield 1 } }",
        "constructor",
    );
    bad(
        "class Rows {}; impl Iterable<int> for Rows { fn* iter()->Iterator<str> {} }",
        "incompatible method",
    );
    bad(
        "class Rows {}; impl Iterator<str> for Rows { fn next()->Option<str>:None }; fn* read()->Iterator<int> { yield from Rows() }",
        "expected type int",
    );
}

#[test]
fn generator_yield_sites_are_checked_once_with_context_and_precise_spans() {
    let source = r#"
        fn* transforms()->Iterator<fn(int)->int> {
            yield |first| first+1
            yield from [|second| second+2]
            yield from (|third| third+3,)
        }"#;
    let analysis = ok(source);
    for name in ["first", "second", "third"] {
        let start = source.find(name).unwrap();
        let span = start..start + name.len();
        let hits: Vec<_> = analysis
            .expr_types
            .iter()
            .filter(|(site, _)| site == &span)
            .map(|(_, ty)| ty)
            .collect();
        assert_eq!(hits, [&Type::Int], "{name}");
    }
    for operand in [
        "\"bad\"",
        "from (1,\"bad\")",
        "from [1,\"bad\"]",
        "from \"bad\"",
    ] {
        let source = format!("fn* wrong()->Iterator<int> {{ yield {operand} }}");
        let analysis = check(&source);
        assert_eq!(analysis.errors.len(), 1, "{source}: {:?}", analysis.errors);
        let error = &analysis.errors[0];
        assert!(error.message.contains("expected type int, found type str"));
        assert_eq!(error.span.offset(), source.find("\"bad\"").unwrap());
        assert_eq!(error.span.len(), 5);
    }
    bad(
        "fn f(*, x:int)->int:x; fn* callbacks()->Iterator<fn(int)->int> { yield from [f] }",
        "positional callback",
    );
}

#[test]
fn generator_calls_infer_elements_of_implemented_interfaces() {
    let rows = r#"
        class Rows<T> {
            let rows:[T]=[]
            fn init(items:[T]) { self.rows=items }
        }
        impl Iterable<T> for Rows<T> {
            fn* iter()->Iterator<T> { yield from self.rows }
        }
        fn* transform<T,R>(source:Iterable<T>, apply:fn(T)->R)->Iterator<R> {
            for x in source { yield apply(x) }
        }
        fn* flatten<T>(sources:[Iterable<T>])->Iterator<T> {
            for source in sources { yield from source }
        }
    "#;
    for call in [
        "transform(Rows([1]), |value|value+1)",
        "transform(apply:|value|value+1,source:Rows([1]))",
        "transform(...(Rows([1]),),apply:|value|value+1)",
    ] {
        let source = format!("{rows}collect({call})");
        let info = ok(&source);
        let start = source.find("|value|").unwrap() + 1;
        assert!(
            info.expr_types.contains(&(start..start + 5, Type::Int)),
            "{call}"
        );
        assert_eq!(
            info.expr_types.last().unwrap().1,
            Type::Array(Box::new(Type::Int))
        );
    }
    let data = r#"collect(flatten([Rows(["train"])]))"#;
    assert_eq!(
        result(&format!("{rows}{data}")),
        Type::Array(Box::new(Type::Str))
    );
    bad(
        &format!("{rows}let bad:[int]={data}"),
        "expected type [int]",
    );
    bad(
        &format!("{rows}transform(Rows([1]), |x|x.upper())"),
        "int has no member",
    );
    // The source's declared interface controls projection, even when a
    // class offers both protocols with different element types.
    let source = r#"
        class Dual {}
        impl Iterator<int> for Dual { fn next()->Option<int>:None }
        impl Iterable<float> for Dual { fn* iter()->Iterator<float> { yield 1.5 } }
        fn* values<T>(xs:Iterator<T>)->Iterator<T> { yield from xs }
        fn* labels<T>(xs:Iterable<T>)->Iterator<T> { yield from xs.iter() }
        (values(Dual()),labels(Dual()))"#;
    assert_eq!(
        result(source),
        Type::Tuple(vec![
            Type::Iterator(Box::new(Type::Int)),
            Type::Iterator(Box::new(Type::Float))
        ])
    );
}

#[test]
fn dual_iteration_protocols_require_compatible_elements_in_either_declaration_order() {
    for (cursor, sequence) in [("Rows", "Rows"), ("Base", "Rows"), ("Rows", "Base")] {
        let iterator = format!("impl Iterator<int> for {cursor} {{ fn next()->Option<int>:None }}");
        let iterable =
            format!("impl Iterable<str> for {sequence} {{ fn* iter()->Iterator<str> {{}} }}");
        for (first, second) in [(&iterator, &iterable), (&iterable, &iterator)] {
            let source = format!(
                "class Base {{}}; class Middle:Base {{}}; class Rows:Middle {{}}; {first}; {second}"
            );
            let info = check(&source);
            assert_eq!(info.errors.len(), 1, "{source}: {:?}", info.errors);
            let error = &info.errors[0];
            assert!(
                error
                    .message
                    .contains("incompatible iteration protocols for Rows"),
                "{error}"
            );
            assert!(error.message.contains("Iterator<int>"), "{error}");
            assert!(error.message.contains("Iterable<str>"), "{error}");
            assert_eq!(error.span.offset(), source.find(second).unwrap());
        }
    }
    for (cursor, sequence) in [
        ("int", "int"),
        ("int", "float"),
        ("any", "int"),
        ("int", "any"),
        ("T", "T"),
        ("[T]", "[T]"),
    ] {
        let source = format!(
            "class Rows<T> {{}};
            impl Iterable<{sequence}> for Rows<T> {{fn* iter()->Iterator<{sequence}> {{}} }};
            impl Iterator<{cursor}> for Rows<T> {{ fn next()->Option<{cursor}>:None }}"
        );
        ok(&source);
    }
    bad(
        "class Rows {}; impl Iterable for Rows { fn* iter()->Iterator<int> {} }; impl Iterator for Rows { fn next()->Option<float>:None }",
        "incompatible iteration protocols",
    );
}

#[test]
fn generator_callbacks_retain_context_and_kinds_inside_literal_and_comprehension_items() {
    let source = r#"
        fn increment(x:int,amount:int=1)->int:x+amount
        fn* simple()->Iterator<fn(int)->int> {
            yield from (increment for n in range(2))
            yield from [increment for n in range(2)]
            yield from (|first| first+n for n in range(2))
            yield from [|second| second+n for n in range(2)]
            yield from if true { [increment] } else: (increment,)
            yield from if true: [|fourth| fourth+1] else: (increment for n in range(2))
        }
        fn* named()->Iterator<(str,fn(int)->int)> {
            yield "inc",increment
            yield from [("inc",increment)]
            yield from {"inc":increment}
            yield from {"inc":increment for n in range(2)}
            yield from {"plus":|third| third+n for n in range(2)}
            yield from if true: {"a": |fifth| fifth+2} else: {"b": increment for n in range(2)}
        }"#;
    let info = ok(source);
    for name in ["first", "second", "third", "fourth", "fifth"] {
        let start = source.find(name).unwrap();
        let site = start..start + name.len();
        assert_eq!(
            info.expr_types
                .iter()
                .filter(|(span, _)| span == &site)
                .map(|(_, ty)| ty)
                .collect::<Vec<_>>(),
            [&Type::Int],
            "{name}"
        );
    }
    let field = "enum E { V {n:int} }; fn* fs()->Iterator<fn(int)->E> {yield from [V]}";
    let errors = check(field).errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].message.contains("named-field constructor"));
    for (ty, item) in [
        ("fn(int)->int", "from (f for n in range(2))"),
        ("fn(int)->int", "from [f for n in range(2)]"),
        (
            "fn(int)->int",
            "from if true {[f]} else: (|n|n+1 for i in range(2))",
        ),
        ("(int,fn(int)->int)", "1,f"),
        ("(int,fn(int)->int)", "from [(1,f)]"),
        ("(int,fn(int)->int)", "from {1:f}"),
        ("(int,fn(int)->int)", "from {n:f for n in range(2)}"),
    ] {
        let source =
            format!("fn f(*, n:int)->int:n; fn* callbacks()->Iterator<{ty}> {{ yield {item} }}");
        let info = check(&source);
        assert_eq!(info.errors.len(), 1, "{source}: {:?}", info.errors);
        let error = &info.errors[0];
        assert!(
            error.message.contains("positional callback"),
            "{source}: {error}"
        );
        assert_eq!(error.span.len(), 1);
        assert_eq!(&source[error.span.offset()..][..1], "f");
    }
}

#[test]
fn generator_analysis_preserves_call_sites_and_rejects_orphan_suspensions() {
    // Spread calls carry a whole-call contract for runtime slot checking.
    let source = "fn twice(n:int)->int:n*2; fn* xs()->Iterator<int> {yield twice(...(3,)); yield from range(...(2,))}";
    let info = ok(source);
    for call in ["twice(...(3,))", "range(...(2,))"] {
        let start = source.find(call).unwrap();
        let span = start..start + call.len();
        assert!(info.call_contracts.contains_key(&span), "{call}");
        assert_eq!(
            info.expr_types
                .iter()
                .filter(|(site, _)| site == &span)
                .count(),
            1,
            "{call}"
        );
    }

    // Embedders can construct statements outside the parser's contextual
    // keyword rules. A block in an ordinary function cannot suspend.
    let mut program = u_syntax::parse("orphan.u", source).unwrap();
    let u_syntax::Stmt::Def { body, .. } = &mut program.items[1] else {
        unreachable!()
    };
    let u_syntax::ExprKind::GeneratorBody(items) = &mut body.kind else {
        unreachable!()
    };
    body.kind = u_syntax::ExprKind::Block(std::mem::take(items));
    let error = u_types::check(&program, "orphan.u", source).unwrap_err();
    assert!(error.message.contains("yield used outside a generator"));
}

#[test]
fn generator_scope_errors_do_not_duplicate_structural_diagnostics() {
    for (transfer, expected) in [
        (
            "yield 1",
            "cannot yield inside an expression or comprehension",
        ),
        ("return 1", "a generator cannot return a value"),
    ] {
        let source = format!(
            "fn* sample(xs:[int])->Iterator<int>{{ (if true {{ {transfer}; 2 }} else {{ 4 }} for x in xs) }}"
        );
        let analysis = check(&source);
        assert_eq!(analysis.errors.len(), 1, "{:?}", analysis.errors);
        let error = &analysis.errors[0];
        assert!(error.message.contains(expected), "{}", error.message);
        assert_eq!(error.span.offset(), source.find(transfer).unwrap());
        assert_eq!(error.span.len(), transfer.len());
    }

    let source = r#"
        fn* outer(xs:[int])->Iterator<int> {
            fn* nested()->Iterator<int> {
                (if true {yield unknown_inner; 2} else:4 for x in xs)
            }
            (if true {return unknown_outer; 2} else:4 for x in xs)
        }
        return 3"#;
    let analysis = check(source);
    assert_eq!(analysis.errors.len(), 5, "{:?}", analysis.errors);
    for (site, expected) in [
        ("yield unknown_inner", "cannot yield inside"),
        ("unknown_inner", "unknown variable"),
        ("return unknown_outer", "cannot return a value"),
        ("unknown_outer", "unknown variable"),
        ("return 3", "return used outside a function or lambda"),
    ] {
        assert!(
            analysis
                .errors
                .iter()
                .any(|error| error.span.offset() == source.find(site).unwrap()
                    && error.span.len() == site.len()
                    && error.message.contains(expected)),
            "{site}: {:?}",
            analysis.errors
        );
    }
}

#[test]
fn generator_analysis_reports_each_structural_error_once_and_bounds_large_inputs() {
    let source = r#"
        fn* sample(xs:[int])->Iterator<int> {
            (if true { yield 1; 2 } else:4 for n in xs)
            (if true { yield 2; 2 } else:4 for n in xs)
            try {yield 3} except {yield 4}
            fn* inner()->Iterator<int> {return 5}
            (if true { return 6; 2 } else:4 for n in xs)
        }"#;
    let info = check(source);
    assert_eq!(info.errors.len(), 6, "{:?}", info.errors);
    for (site, message) in [
        ("yield 1", "expression or comprehension"),
        ("yield 2", "expression or comprehension"),
        ("yield 3", "cannot yield inside try"),
        ("yield 4", "cannot yield inside try"),
        ("return 5", "cannot return a value"),
        ("return 6", "cannot return a value"),
    ] {
        let start = source.find(site).unwrap();
        assert!(
            info.errors.iter().any(|error| error.span.offset() == start
                && error.span.len() == site.len()
                && error.message.contains(message)),
            "{site}: {:?}",
            info.errors
        );
    }

    let source = format!(
        "fn* many()->Iterator<int> {{try {{ {} }} except {{}} }}",
        "yield 1;".repeat(80)
    );
    let info = check(&source);
    assert_eq!(info.errors.len(), 64);
    for (error, (offset, _)) in info.errors.iter().zip(source.match_indices("yield 1")) {
        assert_eq!(error.span.offset(), offset);
        assert!(error.message.contains("cannot yield inside try"));
    }
}

#[test]
fn generator_declarations_check_suspension_exit_and_default_boundaries() {
    for (source, expected) in [
        ("fn* f() {yield 1}", "Iterator<T>"),
        ("fn* f()->any {yield 1}", "Iterator<T>"),
        ("fn* f()->[int] {yield 1}", "Iterator<T>"),
        (
            "fn* f()->Iterator<int> {return ()}",
            "cannot return a value",
        ),
        ("fn* f()->Iterator<int> {yield}", "expected type int"),
        ("fn* f()->Iterator<int> {yield from 3}", "not iterable"),
        (
            "fn* f()->Iterator<int> {return; yield false}",
            "expected type int",
        ),
        ("fn* f<T>(v:T)->Iterator<T> {yield 1}", "expected type T"),
        (
            "fn* f(x:int=false)->Iterator<int> {yield x}",
            "expected type int",
        ),
        (
            "fn* f()->Iterator<int> {fn* g()->Iterator<str> {yield 1}; yield 2}",
            "expected type str",
        ),
        (
            "fn* f()->Iterator<int> {fn g()->str {return 1}; yield 2}",
            "expected type str",
        ),
        (
            "fn* f()->Iterator<int> {try {yield 1} except {}}",
            "cannot yield inside try",
        ),
        (
            "use host; fn* f()->Iterator<int> {with host.ctx() {yield 1}}",
            "cannot yield inside try",
        ),
        (
            "fn* f()->Iterator<int> {let n=if true {yield 1; 2} else:3}",
            "inside an expression",
        ),
        (
            "for i in [1] {fn* f()->Iterator<int> {break}}",
            "outside a loop",
        ),
        (
            "fn* f(x:int=if true {return} else:1)->Iterator<int> {yield x}",
            "outside a function",
        ),
        (
            "fn* f()->Iterator<int> {class X {let field=if true {return} else:1}; yield 1}",
            "outside a function",
        ),
    ] {
        bad(source, expected);
    }
}

#[test]
fn jumps_respect_nested_execution_contexts() {
    ok("while true { if true: break; continue }");
    ok("for x in range(3) { [if true { while true { break }; n } else: x for n in [1]] }");
    ok("fn first(xs:[int])->int { [if true { return x } else: x for x in xs]; 0 }");
    for source in [
        "break",
        "continue",
        "if true: break",
        "while true { fn later() { break } }",
        "for x in [1] { let f=|| continue }",
        "while true { [break for n in [1]] }",
        "while true { [x for x in [1] if continue] }",
        "while true { [x for x in break] }",
        "while true { fn f(n:int=break) {} }",
    ] {
        bad(source, "outside a loop");
    }
    bad(
        "fn f()->int { for x in [1] { break } }",
        "expected type int",
    );
    bad(
        "fn outer() { fn inner(n:int=if true { return } else: 1) {} }",
        "outside a function",
    );
}

#[test]
fn with_binds_a_dynamic_entry_in_a_local_scope() {
    let source = "use host; with host.guard() as (x,y) { let a:int=x; y.run(a) }";
    assert_eq!(result(source), Type::Unit);
    ok("use host; for x in [1] { with host.guard() { if x==1: break } }");
    bad("with 1 {}", "foreign context manager");
    bad("use host; with host.guard() as token {}; token", "unknown");
    bad("use host; with host.guard() { missing }", "missing");
}

#[test]
fn updates_keep_place_rules_and_evaluate_the_target_once() {
    let source = "fn index()->int: 0; let a=[1]; a[index()] += 2";
    let analysis = ok(source);
    assert_eq!(
        analysis
            .expr_types
            .iter()
            .filter(|(span, _)| &source[span.clone()] == "index()")
            .count(),
        1
    );
    ok("let n=1; n+=1; n-=2; n*=3; n/=2; n%=3; n**=2");
    ok("let n=1; let p=&n; *p+=2");
    ok("class M {}; impl MatMul for M { fn matmul(other:M)->M:self }; let m=M(); m @= m");
    ok("use host; let m=host.make(); m[:,0] += host.value");
    bad("let n=1; n+=0.5", "expected type int");
    bad("let a=[1]; a+=[true]", "expected type");
    bad("const n=1; n+=2", "constant");
    bad("let p=(1,2); p[-1]+=2", "writable place");
    bad(r#"let s="ok"; s[-1]+="!" "#, "writable place");
}

#[test]
fn signed_sequence_indices_project_precise_tuple_slots_without_overflow() {
    assert_eq!(result(r#"(1, "x")[-2]"#), Type::Int);
    assert_eq!(result(r#"(1, "x")[-1]"#), Type::Str);
    assert_eq!(result(r#""🐇x"[-2]"#), Type::Str);
    assert_eq!(result("let a=[1]; a[-1]=2; a[-1]+=3; a[-1]"), Type::Int);
    bad("(1,2)[-3]", "tuple index out of range");
    bad("(1,2)[-9223372036854775808]", "tuple index out of range");
    bad("(1,2)[2]", "tuple index out of range");
    bad("(1,2)[-1.5]", "expected type int");
    bad("let a=[1]; a[-1]=true", "expected type int");
    ok("let groups=if true: [1] else: [2]; groups[-1]=3");
    bad(
        r#"let groups=if true: [1] else: ["s"]; let n:int=groups[-1]"#,
        "expected type int",
    );
    bad(
        r#"let groups=if true: [1] else: ["s"]; groups[-1]=1"#,
        "writable place",
    );
    bad(
        r#"let groups=if true: [1] else: [true]; groups.push(1)"#,
        "expected type bool",
    );
}

#[test]
fn comparison_chains_check_adjacent_operands_once() {
    let source = "fn step(x:int=1)->int:x; 0 < step(2) <= 4 != 6 in [5,6]";
    let analysis = ok(source);
    assert_eq!(analysis.argument_types.len(), 1);
    assert_eq!(
        analysis
            .expr_types
            .iter()
            .filter(|(span, _)| &source[span.clone()] == "step(2)")
            .count(),
        1
    );
    assert_eq!(analysis.expr_types.last().unwrap().1, Type::Bool);
    for text in [
        "let i=2; 0 <= i++ < 10",
        "fn clamp(x:int, valid:bool=0<=x<10)->bool:valid; clamp(3)",
        "let valid:fn(int)->bool=|n:int| 1 <= n < 20; valid(3)",
        "let ok:bool=(1<2)==true; ok",
        "0 < 1.5 <= 3",
        "2 in [1,2] == [1,2]",
        "2 not in [3] in [[3]]",
        "let xs=[x for x in range(5) if 0 < x < 4]; 0 < len(xs) <= 3",
        "let x=if true:1 else:2.0; 0<x<=3",
    ] {
        assert_eq!(result(text), Type::Bool, "{text}");
    }
    for (text, part) in [
        ("1 < 2 == true", "2 == true"),
        (r#"0 < 2 < "no""#, r#"2 < "no""#),
        (r#"1 == "s" != "t""#, r#"1 == "s""#),
        (r#"0 < 1 in "str""#, "1"),
        ("1 == 2 in 42", "42"),
    ] {
        let errors = check(text).errors;
        assert_eq!(errors.len(), 1, "{text}: {errors:?}");
        let span = &errors[0].span;
        assert_eq!(&text[span.offset()..span.offset() + span.len()], part);
    }
    assert_eq!(check("a < missing() < b").errors.len(), 3);
    bad("let answer:int=0 < 1 < 2", "expected type int");
    bad("fn f(x:int=0<1<2) {}", "expected type int");
}

#[test]
fn comparison_chains_join_only_reachable_short_circuits() {
    for text in [
        r#"(raise "stop") < 2 < 3 < 4"#,
        r#"1 < (raise "stop") < 3 < 4"#,
    ] {
        assert_eq!(result(text), Type::Never, "{text}");
    }
    assert_eq!(result(r#"1 < 2 < (raise "stop") < 4"#), Type::Bool);
    assert_eq!(result(r#"1 < 2 in (raise "stop")"#), Type::Bool);
    assert_eq!(
        result(r#"let x:any=1; x < 2 < (raise "stop") < 4 < 5"#),
        Type::Any
    );
    assert_eq!(result("use host; 1 < host.x < 2"), Type::Any);
    assert_eq!(
        result("use host; host.x < 1 < 2"),
        Type::Union(vec![Type::Any, Type::Bool])
    );
    assert_eq!(
        result("use host; 0 < 1 < host.x"),
        Type::Union(vec![Type::Bool, Type::Any])
    );
    assert_eq!(result("use host; 0 < 1 in host.data"), Type::Bool);
    let source = "use host; let x:host.Tensor=host.get(); 0 < x <= 3";
    let host =
        u_syntax::parse_interface("host.ui", "module host\nclass Tensor {}\nfn get()->Tensor")
            .unwrap();
    let p = u_syntax::parse("chain.u", source).unwrap();
    let checked = u_types::analyze(&p, "chain.u", source, &[host], &HashMap::new());
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
    assert_eq!(checked.expr_types.last().unwrap().1, Type::Any);
    assert_eq!(result(&("1 <= ".repeat(24) + "3")), Type::Bool);
}

#[test]
fn membership_uses_keys_substrings_and_element_equality() {
    for source in [
        r#""key" in {"key": 1}"#,
        r#"("key",1) in iter({"key": 1})"#,
        r#""🧪a" not in "a🧪b""#,
        r#""" in """#,
        r#""label" in (42, "label")"#,
        "2 in [1.0,2.0]",
        "2.0 in range(3)",
        "2 in []",
        "1 in (n for n in range(3))",
        "let xs:any=42; 1 not in xs",
        "use host; 1 in host.container",
        "class I {}; impl Iterator<int> for I {fn next()->Option<int>:None}; 1 in I()",
        "class A {}; impl Eq<int> for A {fn eq(other:int)->bool:other==1}; 1 in [A()]",
        "fn has<T>(x:T, xs:Iterable<T>)->bool:x in xs; true",
    ] {
        assert_eq!(result(source), Type::Bool, "{source}");
    }
    assert_eq!(result(r#"1 in (raise "error")"#), Type::Never);
    assert_eq!(result(r#"(raise "error") in []"#), Type::Never);
    ok("let ys=[n for n in range(8) if n not in [2,3]]");
}

#[test]
fn membership_checks_each_container_branch_and_visits_operands_once() {
    for (source, reason) in [
        (r#"1 in "123""#, "expected type str"),
        (r#"1 in {"x":1}"#, "expected type str"),
        (r#"("x",1) in {"x":1}"#, "dictionary keys"),
        ("1.0 not in {1:true}", "dictionary keys"),
        (r#"true in (1, "x")"#, "cannot search"),
        (
            "class A {}; impl Eq<str> for A {fn eq(other:str)->bool:true}; 1 in [A(), 1]",
            "cannot search",
        ),
        (r#""3" in range(3)"#, "cannot search"),
        ("1 in 2", "not iterable"),
        ("1 in ()", "not iterable"),
        ("let xs=[1]; 1 in &xs", "not iterable"),
        (
            r#"let xs=if true: [1] else: "x"; 1 in xs"#,
            "expected type str",
        ),
        (r#"let x=if true: 1 else: "x"; x in [1]"#, "cannot search"),
        (
            "class A {}; impl Eq<int> for A {fn eq(other:int)->bool:true}; A() in [A()]",
            "cannot search",
        ),
    ] {
        bad(source, reason);
    }
    let checked = check("leftMissing not in rightMissing");
    assert_eq!(checked.errors.len(), 2, "{:?}", checked.errors);
    let checked = check("let target=if true: [1] else: [true]; missing in target");
    assert_eq!(checked.errors.len(), 1, "{:?}", checked.errors);
}

#[test]
fn array_slice_assignment_checks_iterable_items_and_returns_the_converted_array() {
    for source in [
        "let xs:[float]=[]; xs[:]=range(4)",
        "let xs:[float]=[0.0]; let alias=&xs; alias[0:1]=(1, 2.5)",
        "const xs=[1.0]; xs[::2]=[1]",
        "let xs=[[1.0]]; xs[0][:]=[1,2]",
        "let xs=[1.0]; xs[1:]=xs",
        "let xs=[1.0]; xs[:]=(n for n in range(2))",
        "let xs=[1.0]; let i=0; xs[i++:i++]=[i++]",
        "let xs=[1.0]; let ys:any=range(2); xs[:]=ys",
    ] {
        assert_eq!(
            result(source),
            Type::Array(Box::new(Type::Float)),
            "{source}"
        );
    }
    ok(r#"let xs:[str]=[]; xs[:]="abc""#);
    ok(r#"let xs:[(str,int)]=[]; xs[:]= {"a":1, "b":2}"#);
    ok("fn replace<T>(xs:&[T],ys:Iterable<T>)->[T]:xs[:]=ys");
    assert_eq!(result(r#"let xs=[1]; xs[:]=raise "fail""#), Type::Never);
    assert_eq!(
        result(r#"let xs=[1]; xs[(raise "fail"):]=[2]"#),
        Type::Never
    );
}

#[test]
fn native_slices_are_assignable_only_by_plain_writes_to_arrays() {
    for (source, reason) in [
        ("let xs=[1]; xs[:]=2", "not iterable"),
        ("let xs=[1]; xs[:]=()", "not iterable"),
        ("let xs=[1]; xs[:]=(1,true)", "expected type int"),
        ("let xs=[1]; xs[:]=[1.0]", "expected type int"),
        (
            r#"let xs:[(str,int)]=[]; xs[:]= {"a":1, 2:3}"#,
            "expected type",
        ),
        ("let xs=[1]; xs[true:]=[2]", "expected type int"),
        ("let xs=[1]; xs[::false]=[2]", "expected type int"),
        (
            "let xs=[1]; let alias=&xs; alias[:]=[true]",
            "expected type int",
        ),
        ("let xs=[1]; let p=&xs[:]", "writable place"),
        ("let xs=[1]; xs[:]++", "writable place"),
        ("let xs=[1]; xs[:]+=[2]", "writable place"),
        ("let xs=(1,2); xs[:]=[2]", "writable place"),
        (r#"let xs="ab"; xs[:]="c""#, "writable place"),
        ("let xs={1:2}; xs[:]=[1]", "cannot slice"),
        ("let xs=if true:[1] else:(1,2); xs[:]=[2]", "writable place"),
        (
            "let xs=if true:[1] else:[true]; xs[:]=[2]",
            "expected type bool",
        ),
        (
            "let xs=if true:[1] else:[1.0]; xs[:]=[2.0]",
            "expected type int",
        ),
    ] {
        bad(source, reason);
    }
    let checked = check("let xs=if true:[1] else:[true]; xs[start:stop:stride]=missing");
    assert_eq!(checked.errors.len(), 4, "{:?}", checked.errors);
}

#[test]
fn host_slice_assignment_keeps_dynamic_bounds_and_payloads() {
    let host =
        u_syntax::parse_interface("host.ui", "module host\nclass Tensor {}\nfn get()->Tensor")
            .unwrap();
    for (text, valid) in [
        (r#"use host; let x=host.get(); x["a":"b"]=3"#, true),
        ("use host; let x=host.get(); x[:,0]=3", true),
        (
            "use host; let x=if true:host.get() else:[1]; x[:]=[2]",
            true,
        ),
        (
            "use host; let x=if true:host.get() else:(1,2); x[:]=3",
            false,
        ),
        (
            "use host; let x=if true:host.get() else:[1]; x[:]=[true]",
            false,
        ),
    ] {
        let program = u_syntax::parse("workflow.u", text).unwrap();
        let checked = u_types::analyze(
            &program,
            "workflow.u",
            text,
            std::slice::from_ref(&host),
            &HashMap::new(),
        );
        assert_eq!(
            checked.errors.is_empty(),
            valid,
            "{text}: {:?}",
            checked.errors
        );
    }
}

#[test]
fn default_arguments_are_checked_in_definition_order() {
    ok("let outer=2; fn add(a:int,b:int=a+outer,c:int=b)->int:a+b+c; add(1); add(a:2,c:3)");
    ok("fn pair<T>(x:T,y:T=x)->(T,T):(x,y); let both:(int,int)=pair(1)");
    ok("fn inc(x:int,step:int=1)->int:x+step; let next:fn(int)->int=inc; next(1)");
    ok("fn inc(x:int=1)->int:x+1; fn useIt(f:fn()->int)->int:f(); useIt(inc)");
    bad("fn f(a:int=b,b:int=1) {}", "b");
    bad("fn f(a:int=true) {}", "expected type int");
    bad("fn f<T>(a:T=1) {}", "expected type T");
    bad("fn f(x:int,y:int=0) {}; f(y:1)", "missing required");
    bad("fn f(x:int,y:int=0) {}; f(1,y:true)", "expected type int");
    bad(
        "fn f(x:int,y:int=0) {}; f(1,x:2)",
        "supplied more than once",
    );
    bad(
        "fn f(x:int,y:int=0) {}; let call:fn()->()=f",
        "positional callback",
    );
    bad(
        "fn f(x:int=1) {}; fn g(x:int) {}; let cb=f; cb=g",
        "defaults",
    );
}

#[test]
fn constructors_methods_and_enums_retain_optional_parameters() {
    ok(
        "class Box { let n=0 fn init(x:int=3) { self.n=x } fn read(x:int=self.n)->int:x }; let b=Box(); let n:int=b.read()",
    );
    ok("class A { fn init(x:int=1) {} }; class B:A {}; B()");
    ok("enum E { On fn get(e:E,n:int=1)->int:n }; let n:int=On.get(); E.get(On)");
    bad(
        "class A {fn f(x:int=1) {}}; class B:A {fn f(x:int) {}}",
        "override",
    );
    bad("class A {fn f(x:int=self.missing) {}}", "missing");
}

#[test]
fn exported_defaults_must_agree_with_a_paired_interface() {
    let checked = ok("pub fn f(x:int=1)->int:x; pub class C { fn init(y:int=2) {} }");
    let api = |declarations: &str| {
        u_syntax::parse_interface("api.ui", &format!("module api\n{declarations}")).unwrap()
    };
    let matching = api("fn f(x:int=...)->int\nclass C { fn init(y:int=...) }");
    checked.exports.validate_interface(&matching).unwrap();
    for missing in ["fn f(x:int)->int", "class C { fn init(y:int) }"] {
        assert!(
            checked
                .exports
                .validate_interface(&api(missing))
                .unwrap_err()
                .contains("defaults")
        );
    }

    let source = "use api; api.C(); let n:int=api.f()";
    let program = u_syntax::parse("main.u", source).unwrap();
    let modules = HashMap::from([("api".to_owned(), checked.exports)]);
    u_types::check_module(&program, "main.u", source, &[], &modules).unwrap();
}

#[test]
fn range_accepts_both_lazy_forms_with_optional_step() {
    ok("range(5); range(5,step:2); range(1,5); range(1,5,2); range(5,1,-2)");
    ok("range(end:5); range(end:5,step:2); range(1,end:5); range(start:1,end:5,step:2)");
    ok("range(1,2,step:3); let one:fn(int)->Iterator<int>=range; one(3)");
    ok("let three:fn(int,int,int)->Iterator<int>=range; three(0,3,1)");
    bad("range()", "missing required");
    bad("range(start:1)", "missing required");
    bad("range(1,start:2)", "supplied more than once");
    bad("range(1,2,3,step:1)", "supplied more than once");
    bad("range(1,step:1.0)", "expected type int");
    bad("range(stop:1)", "unknown named");
}

#[test]
fn iterator_intrinsics_share_the_for_loop_protocol_and_preserve_pairs() {
    ok(r#"let it:Iterator<str>=iter("abc")
        let keyed:Iterator<(str,int)>=iter({"a":1})
        let numbered:Iterator<(int,str)>=enumerate(it,start:1)
        let rows:Iterator<(int,(int,str))>=zip(range(4),numbered)
        let out:[str]=[s for n,(i,s) in rows if n<i]
        enumerate([1],-1)"#);
    ok(
        "class C {}; impl Iterator<int> for C { fn next()->Option<int>:None }; let xs:Iterator<int>=iter(C())",
    );
    ok("fn collect(xs:Iterable<int>)->[int]:[x for x in iter(xs)]");
    ok("use vendor; let indexed:Iterator<(int,any)>=enumerate(vendor.data)");
    ok("let letters:fn(str)->Iterator<str>=iter; letters(\"x\")");
    ok("let cb:fn([int])->Iterator<(int,int)>=enumerate; cb([1])");
    bad("iter(42)", "not iterable");
    bad("zip([1],false)", "not iterable");
    bad("enumerate([1],start:true)", "expected type int");
    bad("enumerate(items:[1])", "positional-only");
    bad("iter(items:[1])", "positional");
    ok("let singles:Iterator<(int,)>=zip([1])");
    bad(
        "let out:[str]=[n for i,n in enumerate([1])]",
        "expected type",
    );
    bad("let cb:fn(int)->Iterator<str>=iter", "positional callback");
}

#[test]
fn closed_expansions_preserve_slots_generic_inference_and_duplicate_checks() {
    let source = r#"fn pair<T>(left:T, right:str, n:int=1)->(T,str):(left,right)
        let first:(bool,str)=pair(...[true,"ok"])
        let args=(1,"s")
        let second:(int,str)=pair(...args)
        let third:(int,str)=pair(...(1,), ...:{"right":"ok", "n":true, "n":2})
        let fourth:(str,str)=pair(...:{"right":"ok","left":"x"})
        pair(...[], 1, right:"ok", ...:{})"#;
    let checked = ok(source);
    let spans: Vec<_> = checked
        .argument_types
        .iter()
        .map(|(span, _)| &source[span.clone()])
        .collect();
    assert_eq!(spans, ["1", "right:\"ok\""]);
    bad("fn f(n:int) {}; f(...[true])", "expected type int");
    bad("fn f(n:int) {}; f(...[1,2])", "arguments");
    bad("fn f(n:int) {}; f(...[])", "arguments");
    bad(r#"fn f(n:int) {}; f(...:{"label":1})"#, "unknown named");
    bad(
        r#"fn f(n:int) {}; f(2,...:{"n":1})"#,
        "supplied more than once",
    );
    bad(r#"use host; host.f(n:1,...:{"n":2})"#, "duplicate named");
    bad(
        r#"use host; host.f(...:{"n":1},...:{"n":2})"#,
        "duplicate named",
    );
    bad("use host; host.f(...:1)", "string-keyed mapping");
    bad("use host; host.f(...:{1:true})", "string keys");
    bad("use host; host.f(...())", "not iterable");
    bad(
        "use host; host.f(...:host.options,...[1])",
        "positional arguments",
    );
    bad("use host; host.f(...[missing])", "missing");
}

#[test]
fn open_expansions_preserve_known_constraints_and_defer_uncertain_matches() {
    ok("use host; host.call(...host.batch, ...:host.options)");
    ok("fn f(n:int,m:int)->int:n+m; let xs=[1,2]; let n:int=f(...xs)");
    ok(r#"fn f(x:int,y:str) {}; let args=[1,"x"]; f(...args)"#);
    ok(r#"fn f(x:int,y:str) {}; let xs=[1]; f(...xs, ...["ok"])"#);
    ok("fn f(x:int) {}; let xs:[bool]=[]; f(...xs,1)");
    bad(
        "fn f(x:int,y:str) {}; let xs=[1]; f(...xs, false)",
        "expected type str",
    );
    bad(
        "fn f(x:int,y:str) {}; let xs=[true]; f(...xs)",
        "expected type int",
    );
    bad(
        r#"fn f(x:int,y:str) {}; let opts={"x":1,"y":2}; f(...:opts)"#,
        "expected type str",
    );
    ok(r#"fn f(x:int,y:str) {}; let options={"y":"s"}; f(1,...:options)"#);
    let source = "fn f(x:int,y:int,z:int=0) {}; let xs=[1]; f(...xs,2,z:0)";
    let a = ok(source);
    assert_eq!(a.argument_types.len(), 1);
    assert_eq!(&source[a.argument_types[0].0.clone()], "z:0");
    bad(
        "fn f(n:int) {}; let xs=[true]; f(...xs)",
        "expected type int",
    );
    bad("fn f(n:int) {}; let xs=[1]; f(...xs,1,2)", "arguments");
    bad(
        "fn f(n:int) {}; let xs=[1]; f(...xs,1,n:2)",
        "supplied more than once",
    );
    bad(
        "fn f(n:int) {}; let xs=[1]; f(...xs,missing:1)",
        "unknown named",
    );
    bad(
        r#"fn f(n:int) {}; let opts={"n":true}; f(...:opts)"#,
        "expected type int",
    );
    bad(r#"let opts={"x":"a"}; len(...:opts)"#, "missing required");
}

#[test]
fn open_host_expansions_cannot_cross_positional_or_keyword_boundaries() {
    let api = u_syntax::parse_interface(
        "host.ui",
        r#"module host
        fn fit(x:int, /, *, name:str) -> int
        fn consume(*items:int, **attrs:str) -> int
        class Guard { fn close() -> () }
    "#,
    )
    .unwrap();
    for (source, reason) in [
        ("with host.Guard() as entered { entered.call() }", ""),
        ("host.fit(...p, ...:kw)", ""),
        ("host.fit(...p)", "keyword-only"),
        ("host.fit(...:kw)", "missing required"),
        (
            "let flags=[true]; host.consume(...flags)",
            "expected type int",
        ),
        (
            r#"let counts={"a":1}; host.consume(...:counts)"#,
            "expected type str",
        ),
    ] {
        let source = format!("use host; let p=[1]; let kw={{\"name\":\"s\"}}; {source}");
        let program = u_syntax::parse("workflow.u", &source).unwrap();
        let a = u_types::analyze(
            &program,
            "workflow.u",
            &source,
            std::slice::from_ref(&api),
            &HashMap::new(),
        );
        if reason.is_empty() {
            assert!(a.errors.is_empty(), "{:?}\n{source}", a.errors);
        } else {
            assert!(
                a.errors.iter().any(|e| e.message.contains(reason)),
                "{:?}\n{source}",
                a.errors
            );
        }
    }
}

#[test]
fn ellipsis_is_reserved_for_host_indices() {
    ok("fn last(x:any) -> any: x[..., -1]\nfn fill(x:any) { x[...] = 0 }");
    for target in ["[1]", "(1,)", "\"text\"", "{\"name\": 42}"] {
        bad(
            &format!("let native = {target}; native[...]"),
            "ellipsis requires a host subscript",
        );
    }
}

#[test]
fn streams_and_keyed_comprehensions_keep_their_element_types_and_scopes() {
    assert_eq!(
        result("(x*x for x in range(10))"),
        Type::Iterator(Box::new(Type::Int))
    );
    assert_eq!(
        result(r#"{s:len(s) for s in ["abc", "ab"] if len(s)>0}"#),
        Type::Dict(Box::new(Type::Str), Box::new(Type::Int))
    );
    ok(r#"
fn source(n: int) -> Iterator<int>: (n+y for y in range(n))
let sizes: Dict<str, int> = {name: n for (n,name) in enumerate(["a","b"])}
fn head(xs: Iterator<int>) -> Option<int>: xs.next()
let first: Option<int> = head(n for n in source(2) if n > 0)
let build = (|| { return i } for i in range(10))
"#);
    bad("{x:x for x in [0.1]}", "dictionary keys");
    bad(
        "fn f() { let s = (if true {return} for x in range(3)) }",
        "return used outside",
    );
    bad("let g=(x for x in [1]); x", "unknown");
    bad("let d={x:x for x in [1] if x}", "bool");
    bad("let bad:Iterator<str>=(i for i in range(3))", "expected");
}

#[test]
fn omitted_lambda_types_follow_the_bound_callback_slot() {
    let apply = "fn apply<T,U>(f:fn(T)->U,x:T)->U: f(x); ";
    for call in [
        "apply(|value|value+1,41)",
        "apply(x:41,f:|value|value+1)",
        "apply(f:|value|value+1,x:41)",
        "apply(|value|value+1,...(41,))",
        r#"apply(|value|value+1,...:{"x":41})"#,
    ] {
        let src = format!("{apply}{call}");
        let checked = ok(&src);
        let offset = src.find("|value|").unwrap() + 1;
        assert!(
            checked
                .expr_types
                .contains(&(offset..offset + 5, Type::Int)),
            "{src}"
        );
        assert_eq!(checked.expr_types.last().unwrap().1, Type::Int);
    }
    assert_eq!(
        result(&format!("{apply}apply(|n|[n,n],7)")),
        Type::Array(Box::new(Type::Int))
    );
    bad(
        &format!("{apply}apply(|n|n.upper(),21)"),
        "int has no member",
    );
    let errors = check(&format!("{apply}apply(|n|missing(n), unknown:2)")).errors;
    assert_eq!(
        errors
            .iter()
            .filter(|err| err.message.contains("missing"))
            .count(),
        1,
        "{errors:?}"
    );
}

#[test]
fn implicit_callbacks_keep_context_across_returns_and_branches() {
    for src in [
        "let f:fn(int)->str=|x|x.upper()",
        "let f:fn(int)->str=|x|str(x); f=|x|x.upper()",
        "fn make()->fn(int)->str: |x|x.upper()",
        "fn make()->fn(int)->str { let unused=0; |x|x.upper() }",
        "fn make()->fn(int)->str { return |x|x.upper() }",
        "fn make()->fn(int)->str: if true: |x|x.upper() else: |x|str(x)",
        "fn make()->fn(int)->str { return try: |x|str(x) except: |x|x.upper() }",
        "let a:Result<int,str>=Ok(1); let f:fn(int)->str=match a { Ok(n): |x|x.upper(); _: |x|str(x) }",
        "fn read(f:fn(int)->str=|x|x.upper())->str: f(2)",
        "class Layer { let f:fn(int)->str=|x|x.upper() }",
        "let fs:[fn(int)->str]=[|x|x.upper()]",
        "let fs:[fn(int)->str]=[|x|x.upper() for i in range(3)]",
        "let fs:Iterator<fn(int)->str>=(|x|x.upper() for i in range(3))",
        "fn fs()->Iterator<fn(int)->str> {return (|x|x.upper() for i in range(3))}",
        "let fs:Dict<int,fn(int)->str>={i:|x|x.upper() for i in range(3)}",
        "let fs:(fn(int)->str,bool)=(|x|x.upper(),true)",
        r#"let fs:Dict<str,fn(int)->str>={"one":|x|x.upper()}"#,
        "let add:fn(int)->fn(int)->str=|y| |x|x.upper()",
        "let add:fn(int)->fn(int)->str=|y| {return |x|x.upper()}",
        "sorted([1,2],key:|x|x.upper())",
        "min(1,2,key:|x|x.upper())",
        "max([1,2],key:|x|x.upper())",
    ] {
        bad(src, "int has no member");
    }
    bad("let f:fn(int)->int=|x,y|x", "expected type fn");
    ok("let scale:fn(int,float)->float=|n,w:float|n*w");
    ok("let f:fn(int)->str=|x:any|x.upper()");
    ok("let f=|x|x.arbitrary(); use mystery; mystery.map(|x|x.arbitrary())");
    // Neither the expected type nor a neighboring statement leaks into this lambda.
    ok("fn make()->fn(int)->int { let g=|x|x.arbitrary(); |x|x+1 }");
    ok("let f:fn(int)->int=try: |x|x except: |x|x+1 finally: |x|x.anything()");
}

#[test]
fn tuple_reassignment_checks_existing_slots_without_defining_names() {
    let source = "let left=0\nleft, missing=1,2\nlet missing=3";
    let analysis = check(source);
    assert_eq!(analysis.errors.len(), 1);
    let error = &analysis.errors[0];
    assert!(error.message.contains("unknown variable `missing`"));
    assert_eq!(error.span.offset(), source.find("missing").unwrap());
    assert_eq!(error.span.len(), "missing".len());
    let scalar = check("missing=3");
    assert_eq!(scalar.errors.len(), 1);
    assert_eq!(scalar.errors[0].message, error.message);
    for (source, reason) in [
        ("let a=1\nconst b=2\na,b=2,1", "constant binding"),
        ("let a,b=1,2\na,b=1,\"bad\"", "expected type int"),
        ("let a,b=1,2\na,b=[3]", "expects 2 values"),
        ("let a,b=1,2\na,(b,_)=3,[4]", "expects 2 values"),
        ("let a,b=1,2\na,b=false", "iterable"),
        (
            "let a,b=1,2\nlet xs=[0]\na,...xs,b=3,\"bad\",4",
            "expected type [int]",
        ),
    ] {
        bad(source, reason);
    }
    ok("let a,b=0,1\nif true { let b=\"old\"; a,b=1,\"new\" }\nb=2");
    ok("fn swap<T>(x:T,y:T)->(T,T) { x,y=y,x; return x,y }");
    ok("fn early()->int { let a,b=0,0; a,b=if true{return 7}else{return 8} }");
    assert_eq!(
        result("let a,b=1,2\nif true {a,b=b,a} else {()}"),
        Type::Unit
    );
}

#[test]
fn assignment_occurrences_report_their_slots_but_do_not_retype_dynamic_names() {
    let text = "let n=0.0\nlet tail:any=[]\nn,...tail=1,2,\"s\"\ntail";
    let analysis = ok(text);
    let at = text.find("n,...").unwrap();
    let rest = text.find("...tail").unwrap() + 3;
    let array = Type::Array(Box::new(Type::Union(vec![Type::Int, Type::Str])));
    assert!(analysis.expr_types.contains(&(at..at + 1, Type::Float)));
    assert!(analysis.expr_types.contains(&(rest..rest + 4, array)));
    assert_eq!(analysis.expr_types.last().unwrap().1, Type::Any);

    let invalid = "let n=0\nn,lost=1,2";
    let site = invalid.find("lost").unwrap();
    assert!(
        check(invalid)
            .expr_types
            .contains(&(site..site + 4, Type::Any))
    );
}

#[test]
fn assignment_positions_supply_callback_context_and_preserve_call_conventions() {
    for target in [
        "f=|x|x.bad()",
        "f,n=|x|x.bad(),1",
        "_,(f,n)=1,[|x|x.bad(),2]",
    ] {
        bad(
            &format!("let f:fn(int)->int=|x|x\nlet n=0\n{target}"),
            "int has no member",
        );
    }
    bad(
        "let fs:[fn(int)->int]=[]\nlet n=0\nn,...fs=3,|x|x.bad()",
        "int has no member",
    );
    for write in ["f=|v:int|v", "f,n=|v:int|v,1"] {
        bad(
            &format!("let f=|x:int|x\nlet n=0\n{write}"),
            "keyword label",
        );
    }
    bad(
        "fn one(x:int=1)->int:x\nfn two(x:int)->int:x\nlet f=one\nlet n=0\nf,n=two,1",
        "parameter kinds or defaults",
    );
    bad(
        "let lookup={1:2}.get\nlet n=0\nlookup,n={1:true}.get,2",
        "fallback contract",
    );
    ok("let f:fn(int)->int=|x|x\nlet n=0\nf,n=|y|y+1,2\nf(n)");
    ok("fn a(x:int,/)->int:x\nfn b(y:int,/)->int:y\nlet f,g=a,b\nf,g=g,f");
}
