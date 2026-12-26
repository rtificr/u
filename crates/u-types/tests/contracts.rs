//! Regression matrix for U01–03, U15, U20–45 and U57.
use std::collections::HashMap;
use u_types::{Analysis, Type};

fn analyze(source: &str) -> Analysis {
    let p = u_syntax::parse("contract.u", source)
        .unwrap_or_else(|e| panic!("parse failed at {}: {e}\n{source}", e.span.offset()));
    u_types::analyze(&p, "contract.u", source, &[], &HashMap::new())
}
fn succeeds(source: &str) -> Analysis {
    let analysis = analyze(source);
    assert!(
        analysis.errors.is_empty(),
        "{:?}\n{source}",
        analysis.errors
    );
    analysis
}
fn rejects(source: &str, reason: &str) {
    let analysis = analyze(source);
    assert!(
        analysis.errors.iter().any(|e| e.message.contains(reason)),
        "expected {reason:?}, got {:?}\n{source}",
        analysis.errors
    );
    for e in analysis.errors {
        assert!(
            source
                .get(e.span.offset()..e.span.offset() + e.span.len())
                .is_some(),
            "{source}"
        );
    }
}
fn result(source: &str) -> Type {
    succeeds(source).expr_types.last().unwrap().1.clone()
}

#[test]
fn builtin_files_and_language_contracts_bootstrap_without_discarded_bodies() {
    for ((name, program), (path, text)) in
        u_syntax::core_programs().iter().zip(u_syntax::CORE_SOURCES)
    {
        assert_eq!(name, path);
        u_types::check(program, *name, *text).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    for source in [
        "@lang(\"print\") fn custom(x:str)->int: 1",
        "@lang(\"print\") fn print(value:any) {}",
        "@lang(\"missing\") fn print(value:any)",
        "@lang(\"array.push\") fn push(value:int)",
        "@lang(\"array\") class Array<T> { @lang(\"array.len\") fn len() -> bool }",
        "@lang(\"print\") let x=1",
        "@other @lang(\"print\") fn print(value:any)",
    ] {
        rejects(source, "@lang");
    }
}

#[test]
fn builtin_calls_retain_arity_labels_and_operand_restrictions() {
    succeeds("assert(true); assert(false,\"why\"); let f=len; f((1,)); f(\"a\"); f({}); f([1])");
    for source in [
        "len(())",
        "len(2)",
        "len(1.0)",
        "len(Some(1))",
        "len(range(1,2))",
        "let f=len; f(false)",
        "let f: fn(any)->int=len; f(2)",
    ] {
        rejects(source, "len requires");
    }
    for source in [
        "assert()",
        "assert(true,\"why\",3)",
        "range(1,2,3,4)",
        "len(1,2)",
        "[1].len(0)",
    ] {
        rejects(source, "arguments");
    }
    for source in [
        "[1].push(value:2)",
        "Some(value0: 1)",
        "let f:fn(int)->int=|x:int|x; f(arg0:1)",
    ] {
        rejects(source, "positional");
    }
    rejects("assert(true,0)", "str");
    rejects("range(1.0,2)", "int");
}

#[test]
fn print_has_variadic_values_and_optional_keyword_controls() {
    succeeds("print(); print(1, 2); print(...range(3), sep: \"\", end: \"!\", flush: true)");
    succeeds("let f = print; f(1, true, (2, 3)); f(...:{\"sep\": \"-\"})");
    succeeds("let f: fn(any) -> () = print; f((1, 2))");
    succeeds("let f: fn() -> () = print; f()");
    rejects("let f: fn(int) -> () = print; f(1, 2)", "arguments");
    rejects("let f = print; f(sep: 1)", "expected type str");
    rejects("print(...:{\"end\": true})", "expected type str");
    rejects("print(1, flush: 1)", "expected type bool");
    rejects("print(value: 1)", "unknown named");
    rejects("print(values: 1)", "unknown named");
    rejects("print(sep: \" \", ...:{\"sep\": \"!\"})", "duplicate named");
}

#[test]
fn dynamic_receivers_still_check_all_arguments_and_expressions() {
    for source in [
        "use vendor; vendor.f(1+\"bad\")",
        "let f:any=print; f(1+\"bad\")",
        "use vendor; vendor.f(n: 1+\"bad\")",
    ] {
        rejects(source, "expected type int");
    }
    let errors = analyze("let n=1; n(missing, 3+\"bad\")").errors;
    assert!(errors.iter().any(|e| e.message.contains("not callable")));
    assert!(errors.iter().any(|e| e.message.contains("missing")));
    assert!(errors.iter().any(|e| e.message.contains("int")));
    rejects("use host; host.f(n:1,n:2)", "duplicate named");
    rejects("use host; host.f(n:1,2)", "positional");
    succeeds(
        "use host; let a=host.make([1.0],kind:host.kind); let b=(2.0*a + -a) @ a; b[:,0:2] = a[0,0]; for n in a { print(n) }",
    );
    assert_eq!(result("use host; let a=host.make(); (a==3)[0]"), Type::Any);
    assert_eq!(result("use host; 2 ** host.value"), Type::Any);
    rejects("use host; host.values[0:missing]", "missing");
}

#[test]
fn front_end_checks_c_abi_and_positional_only_calls_even_through_aliases() {
    for (params, result, reason) in [
        ("x:str", "int", "only int and float"),
        ("a:int,b:int,c:int,d:int,e:int", "int", "at most four"),
        ("", "bool", "only int and float"),
    ] {
        rejects(
            &format!("extern c \"fixture\" {{ fn api({params})->{result} }}"),
            reason,
        );
    }
    let c = "extern c \"fixture\" { fn compute(x:float)->int as \"real_symbol\" };";
    assert_eq!(result(&format!("{c} compute(1.5)")), Type::Int);
    rejects(&format!("{c} compute(x:1.0)"), "positional");
    rejects(&format!("{c} compute(1)"), "exact type float");
    rejects(
        &format!("{c} let f:fn(float)->int=compute; f(1)"),
        "exact type float",
    );

    let mixed = r#"extern c "fixture" { fn project(n:int,x:float,k:int,b:float)->float };"#;
    assert_eq!(
        result(&format!("{mixed} project(2,1.5,3,0.0)")),
        Type::Float
    );
    succeeds(&format!("{mixed} project(...(2,1.5),3,0.0)"));
    rejects(&format!("{mixed} project(2,1.5,3.0,0.0)"), "exact type int");
    rejects(
        &format!("{mixed} let f:fn(int,float,int,float)->float=project; f(2,1.5,3,0)"),
        "exact type float",
    );
    rejects(&format!("{mixed} project(2,1.5,3,b:0.0)"), "positional");
}

#[test]
fn scopes_cover_values_types_imports_and_implementations() {
    for source in [
        "print(missing)",
        "if true { let hidden=1 }; hidden",
        "if false {use host}; host.f()",
        "fn read()->int: future; let future=1",
        "if true {use host.*; unknown()}; unknown()",
    ] {
        rejects(source, "unknown variable");
    }
    rejects(
        "if false { class Hidden {} }; class Derived: Hidden {}",
        "superclass",
    );
    rejects(
        "class A {}; if true { impl Neg for A { fn neg()->int:1 } }",
        "same scope",
    );
    rejects("let n=1; fn f()->int:n; let n=\"late\"", "duplicate");
    rejects("fn f(){pub let n=2}", "module scope");
    rejects("const x=1; x=2", "constant");
    rejects("class Loop:Loop {}", "inheritance cycle");
    succeeds("let a=1; if true { let a=\"local\"; let b:str=a }; let b:int=a");
    succeeds("fn fib(n:int)->int: if n<=1: n else: fib(n-1)+fib(n-2)");
}

#[test]
fn path_types_keep_heterogeneous_values_missing_else_and_return_paths_distinct() {
    for sequence in [
        "1,true,\"s\"",
        "1,\"s\",true",
        "true,1,\"s\"",
        "true,\"s\",1",
        "\"s\",1,true",
        "\"s\",true,1",
    ] {
        rejects(
            &format!("let a=[{sequence}]; let v:int=a[0]"),
            "expected type int",
        );
        rejects(&format!("let a:[int]=[{sequence}]"), "expected type [int]");
        succeeds(&format!("let a:[any]=[{sequence}]; print(a)"));
    }
    rejects("let a:[int] = [1,\"s\"]", "[int]");
    rejects("let x:int=if true:1", "()");
    rejects(
        "fn f(v:bool)->int { if v {return 1}; \"bad\" }",
        "expected type int",
    );
    rejects("fn f(v:bool)->int { while v {return 1} }", "found type ()");
    rejects("return 2", "outside a function");
    succeeds("fn f() -> int { let g=|| {return \"s\"}; 1 }");
    succeeds("fn f()->int { match Some(2) { Some(x) { return x } None { return 0 } } }");
    succeeds("fn f()->int { let n=if true {return 1} else:2; 3 }");
    succeeds(
        "let f:fn()->int=||{return 5}; fn one():1; fn two(){2}; let a:()=one(); let b:()=two()",
    );
    assert_eq!(result("let i=1; while i>0 {i--}"), Type::Unit);
}

#[test]
fn annotations_are_structural_with_explicit_binders_and_fresh_call_sites() {
    succeeds(
        "class X {}; fn id<Item>(x:Item)->Item:x; let n:int=id(1); let x:X=id(X()); let s:str=id(\"s\")",
    );
    succeeds(
        "let val:((int,int),int)=((1,2),3); let f:fn((int,int))->int=|p:(int,int)|p[1]; let t:(any,int)=(\"a\",1)",
    );
    succeeds("fn id<T>(x:T)->T:x; let f:fn(int)->int=id; let n:int=f(1)");
    rejects("fn id<T>(x:T)->T:1", "expected type T");
    rejects("fn f(x:Missing)->Missing:x", "must be declared");
    rejects(
        "fn f(x:Option<int,str>)->Option<int,str>:x",
        "expects 1 type arguments",
    );
    rejects("let x:T=1", "must be declared");
    rejects(
        "fn f(x:int)->int:x; let g:fn(float)->int=f",
        "expected type fn(float)",
    );
    succeeds("fn f(x:float)->int:1; let g:fn(int)->float=f");
    let text = "fn f(x: Missing) -> Missing: x";
    let bad = analyze(text);
    assert_eq!(
        bad.errors
            .iter()
            .map(|e| e.span.offset())
            .collect::<Vec<_>>(),
        [
            text.find("Missing").unwrap(),
            text.rfind("Missing").unwrap()
        ]
    );
    assert_eq!(
        u_types::parse_type("&dict<str, (int, fn(int)->str)>").to_string(),
        "&dict<str, (int, fn(int) -> str)>"
    );
}

#[test]
fn nested_references_round_trip_between_checked_types_and_parameter_annotations() {
    let text = "fn put(x:& &int,n:int){*(*x)=n};let n=1;let p=&n;put(&p,3);n";
    assert_eq!(result(text), Type::Int);
    let program = u_syntax::parse("contract.u", text).unwrap();
    let u_syntax::Stmt::Def { params, .. } = &program.items[0] else {
        panic!("expected a function")
    };
    let nested = result("let n=1;let p=&n;&p");
    assert_eq!(nested.to_string(), "& &int");
    assert_eq!(u_types::parse_type(&params[0].annotation), nested);
    assert_eq!(u_types::parse_type(&nested.to_string()), nested);
    rejects(
        "fn put(x:& &int,n:int){*(*x)=n};let n=1;put(&n,3)",
        "expected type & &int, found type &int",
    );
}

#[test]
fn references_and_indexed_places_preserve_mutability_and_element_types() {
    succeeds("let a=[1]; let p:&int=&a[0]; *p=2; (*p)++; let r=&a; r.push(3); let x:int=r[0]");
    succeeds("const values=[1]; values.push(2); values[0]=4");
    rejects("let n=1; let x:int=&n", "&int");
    rejects("let x=&1", "writable place");
    rejects("let x=1; *x", "dereference");
    rejects("let x=1; let p=&x; *p++", "number");
    rejects("let x=1; let p:&float=&x", "expected type &float");
    rejects("let x=(1,2); x[0]=2", "writable place");
    rejects("let s=\"a\"; s[0]=\"b\"", "writable place");
    rejects("let a=[1]; a[:]+=[2]", "writable place");
    rejects("let d={\"key\":1}; d[2]=3", "str");
    rejects("let d={1.0:1}", "keys");
    rejects("let d:dict<float,int>={}", "keys");
    rejects("[1][\"bad\"]", "int");
    rejects("[1][\"bad\":]", "int");
    assert_eq!(result("(1,\"two\")[1]"), Type::Str);
    assert_eq!(result("[1,2,3][::-1]"), Type::Array(Box::new(Type::Int)));
    assert_eq!(result("\"abc\"[1:2]"), Type::Str);
}

#[test]
fn operator_dispatch_uses_validated_explicit_interfaces_and_inheritance() {
    for member in ["let add=0", "fn add()->int:0", "fn add(x:int,y:int)->int:1"] {
        rejects(&format!("class Box {{ {member} }}; Box()+Box()"), "Add.add");
    }
    assert_eq!(
        result(
            "class Base {}; impl Add for Base {fn add(other:Base)->int:1}; class Child:Base {}; Child()+Child()"
        ),
        Type::Int
    );
    assert_eq!(
        result("class M {}; impl Or for M {fn or(other:M)->int:42}; M()||M()"),
        Type::Int
    );
    assert_eq!(
        result("class M {}; impl Neg for M {fn neg()->int:42}; -M()"),
        Type::Int
    );
    assert_eq!(
        result("class M {}; impl Not for M {fn not()->bool:false}; !M()"),
        Type::Bool
    );
    assert_eq!(
        result("class M {}; impl MatMul for M {fn matmul(other:M)->M:self}; M() @ M()"),
        Type::Named("M".into())
    );
    rejects(
        "class M {}; impl Eq for M {fn eq(other:M)->int:42}",
        "incompatible",
    );
    rejects(
        "class M {}; impl Add for M {fn add()->int:42}",
        "incompatible",
    );
    rejects(
        "class M {}; impl Neg for M {fn neg()->int:1}; impl Neg for M {fn neg()->int:2}",
        "duplicate",
    );
    for source in ["1.0+1", "1+1.0", "1.0**2", "1**2.0", "2.5%1"] {
        assert_eq!(result(source), Type::Float);
    }
    for source in [
        "1==1.0",
        "1.0==1",
        "None==None",
        "Some(1)==Some(2)",
        "(1,2)==(3,4)",
        "[1]==[2]",
    ] {
        assert_eq!(result(source), Type::Bool);
    }
}

#[test]
fn floor_division_bitwise_and_shift_contracts() {
    for source in [
        "-7 // 3",
        "6 & 3",
        "6 | 3",
        "6 ^ 3",
        "1 << 2",
        "-3 >> 1",
        "~42",
        "let n=7; n.floordiv(2)",
        "let n=7; n.invert().bitand(7).bitor(1).bitxor(2).shl(1).shr(2)",
        "let n=7; n//=2; n&=3; n|=8; n^=1; n<<=2; n>>=1; n",
        "let n=7; let alias=&n; *alias & 3",
    ] {
        assert_eq!(result(source), Type::Int, "{source}");
    }
    for source in [
        "7.0 // 2",
        "-7 // 2.5",
        "let n=7.0; n.floordiv(2)",
        "let n=7.0; n//=2",
    ] {
        assert_eq!(result(source), Type::Float, "{source}");
    }
    for source in [
        "true & false",
        "false | true",
        "true ^ true",
        "let b=true; b&=false; b|=true; b^=false; b",
        "true.bitand(false).bitor(false).bitxor(true)",
    ] {
        assert_eq!(result(source), Type::Bool, "{source}");
    }
    for source in [
        "3 & 1 << 2 == 0",
        "1 | 2 < 4",
        "1 ^ 2 >= 0",
        "class A {}; impl Shl<int,bool> for A {fn shl(other:int)->bool:true}; A() << 1 + 1",
        "class A {}; impl BitAnd<int,bool> for A {fn bitand(other:int)->bool:true}; A() & 1 << 2",
        "class A {}; impl BitXor<int,bool> for A {fn bitxor(other:int)->bool:true}; A() ^ 6 & 2",
        "class A {}; impl BitOr<int,bool> for A {fn bitor(other:int)->bool:true}; A() | 3 ^ 1",
    ] {
        assert_eq!(result(source), Type::Bool, "{source}");
    }
    assert_eq!(result(r#"false & (raise "fail")"#), Type::Never);
    assert_eq!(result(r#"true | (raise "fail")"#), Type::Never);
    assert_eq!(result(r#"~(raise "fail")"#), Type::Never);
    for (source, reason) in [
        ("true // false", "FloorDiv.floorDiv"),
        ("~true", "Invert.invert"),
        ("~1.0", "Invert.invert"),
        ("1 & 0.5", "expected type int"),
        ("1.0 | 3", "BitOr.bitOr"),
        ("true ^ 1", "expected type bool"),
        ("true << 1", "Shl.shl"),
        ("1 >> true", "expected type int"),
        ("1 << 2.0", "expected type int"),
        ("let n=7; n//=2.0", "expected type int"),
        ("let n=7; n.bitand(true)", "expected type int"),
        ("let n=7; n.invert(1)", "arguments"),
        ("let n=if true: 1 else: false; ~n", "Invert.invert"),
        ("const n=1; n<<=1", "constant"),
    ] {
        rejects(source, reason);
    }
}

#[test]
fn operator_protocols_bind_explicit_custom_signatures_and_host_values() {
    for (symbol, protocol, method) in [
        ("//", "FloorDiv", "floordiv"),
        ("&", "BitAnd", "bitand"),
        ("|", "BitOr", "bitor"),
        ("^", "BitXor", "bitxor"),
        ("<<", "Shl", "shl"),
        (">>", "Shr", "shr"),
    ] {
        let declaration = format!(
            r#"class Mask {{}}
impl {protocol}<int, str> for Mask {{ fn {method}(other:int)->str:"item" }}
class Child:Mask {{}}"#
        );
        assert_eq!(
            result(&format!("{declaration}; Child() {symbol} 2")),
            Type::Str
        );
        rejects(
            &format!("{declaration}; Child() {symbol} true"),
            "expected type int",
        );
        rejects(
            &format!("{declaration}; let mask=Mask(); mask {symbol}= 2"),
            "expected type Mask",
        );
        rejects(
            &format!("class M {{ fn {method}(other:int)->int:0 }}; M() {symbol} 2"),
            protocol,
        );
    }
    assert_eq!(
        result("class T {}; impl Invert<bool> for T {fn invert()->bool:true}; ~T()"),
        Type::Bool
    );
    rejects(
        "class T {}; impl Invert<int> for T {fn invert()->bool:true}",
        "incompatible",
    );
    rejects(
        "class T {}; impl Shl<int, int> for T {fn shl(other:float)->int:1}",
        "incompatible",
    );
    let host =
        u_syntax::parse_interface("host.ui", "module host\nclass Tensor {}\nfn get()->Tensor")
            .unwrap();
    for op in [
        "~t", "t // 2", "1.0 // t", "t & 1", "true | t", "t ^ t", "t << 2", "1 >> t",
    ] {
        let text = format!("use host; let t=host.get(); {op}");
        let program = u_syntax::parse("operators.u", &text).unwrap();
        let checked = u_types::analyze(
            &program,
            "operators.u",
            &text,
            std::slice::from_ref(&host),
            &HashMap::new(),
        );
        assert!(checked.errors.is_empty(), "{op}: {:?}", checked.errors);
        assert_eq!(checked.expr_types.last().unwrap().1, Type::Any);
    }
}

#[test]
fn classes_are_nominal_and_implementation_contracts_include_payloads() {
    succeeds(
        "let seed=2; class A { let x=seed let y=self.x fn init(n:int){self.x=n} fn f()->int:self.y }; class B:A {fn f()->int:super.f()+1}; let a:A=B(1); let n:int=a.f()",
    );
    succeeds(
        "interface Reader<Item>{fn read()->Item}; class Source {}; impl Reader<int> for Source {fn read()->int:4}; let r:Reader<int>=Source(); let n:int=r.read()",
    );
    succeeds(
        "let empty:any=(); class Box<Item> {let x:Item=empty fn init(n:Item){self.x=n} fn get()->Item:self.x}; let box:Box<int>=Box(1); let n:int=box.get()",
    );
    rejects("class Empty {}; let n:int=Empty()", "expected type int");
    rejects("class Empty {}; Empty(1)", "arguments");
    rejects("class C {let x:int=\"bad\"}", "int");
    rejects("class C {let x=1 fn f(){self.x=\"bad\"}}", "int");
    rejects(
        "class C { const value=1 }; let c=C(); c.value=2",
        "writable",
    );
    rejects("class C<T>{let x:T=1}", "expected type T");
    rejects("class C {fn f(self:int){}}", "self or super");
    rejects("class C {fn f(){}}; C.f()", "no member");
    rejects(
        "class A {let f=|| 1}; class B:A {fn f()->int:1}",
        "inherited field",
    );
    rejects(
        "class A {fn f(x:int)->int:x}; class B:A {fn f()->str:\"s\"}",
        "override",
    );
    rejects(
        "interface R {fn read(n:int)->int}; class C {}; impl R for C {fn read()->str:\"s\"}",
        "incompatible",
    );
    rejects(
        "interface R {fn read(n:int)->int}; class C {}; impl R for C {}",
        "missing method",
    );
    rejects("class C {fn call(){}}; impl fn() for C {}", "callable");
    rejects("class C {fn call(){}}; let c=C(); c()", "not callable");
    rejects(
        "class C {}; impl fn(x:int)->int for C {x}; C()(\"bad\")",
        "int",
    );
}

#[test]
fn enum_owners_constructors_and_patterns_are_checked_for_every_application() {
    succeeds(
        "enum P { Pair {x:int,y:str} }; let v=P.Pair(y:\"two\",x:1); let n:int=match v {P.Pair(n,_):n}",
    );
    succeeds("enum State { On Off }; let n:int=match State.On { State.On:1 _:0 }");
    succeeds("enum E { V(int,int) }; match V(1,2) { V(_,_):0 }");
    succeeds("enum E { On fn ready(v:E)->bool:true }; let ok:bool=On.ready(); E.ready(On)");
    for source in [
        "match Some(1) {Some(n):n}",
        "let x:Result<int,str>=Err(\"oops\"); match x { Ok(n):n }",
    ] {
        rejects(source, "non-exhaustive");
    }
    rejects("match 1 { Some(x):x }", "requires an enum");
    rejects("match None {Some(x):x None:0 None:1}", "duplicate");
    rejects("match None {Some(x):x None:0 Other:1}", "unknown variant");
    rejects("match None {Some:1 None:0}", "pattern bindings");
    rejects("match None { _:0 None:1 }", "wildcard");
    rejects(
        "enum E { V(int,int) }; match V(1,2) { V(n,n):n }",
        "duplicate declaration",
    );
    rejects(
        "enum E { V(int) }; match V(1) { V(_):_ }",
        "unknown variable",
    );
    rejects("enum E { V {n:int} }; V(1)", "field");
    rejects("enum E { On }; enum F { On }", "duplicate");
    rejects(
        "enum E { On }; enum F { Off }; match On { F.Off:1 }",
        "does not belong",
    );
    rejects("enum E:int { \"s\":On }", "discriminator");
    rejects("enum E:int { 1:On 1:Off }", "duplicate");
    rejects(
        "enum E { On fn f()->int:1 }; On.f()",
        "no instance receiver",
    );
    rejects("let v:str=match Some(4){Some(x):x None:\"none\"}", "int");
    rejects("let v:Option<str>=Some(1).map(|x:int|x)", "Option<int>");
}

#[test]
fn decorators_check_factories_targets_and_result_types() {
    succeeds(
        "fn replace(x:any)->int:1; fn factory()->fn(any)->int:replace; @factory() let x=2; let n:int=x",
    );
    rejects("fn replace(v:any)->str:\"s\"; @replace let n:int=1", "int");
    rejects(
        "fn factory(x:int)->any:print; @factory() let n=1",
        "arguments",
    );
    rejects("@missing enum E { On }", "unknown variable");
    rejects("class C { @tag fn m(){} }", "not supported");
    rejects("@tag interface I {}", "not supported");
    rejects("@tag use package", "not supported");
    assert_eq!(
        result("fn replace(v:any)->str:\"s\"; @replace fn f(){}; f"),
        Type::Str
    );
}

#[test]
fn iteration_preserves_builtin_pairs_optional_values_and_user_element_types() {
    succeeds(
        "let a:Array<int>=[1,2]; let d:Dict<str,int>={\"a\":1}; let it:Iterator<(str,int)>=d.iter(); for pair in d {let k:str=pair[0]; let n:int=pair[1]}",
    );
    assert_eq!(result("range(0,2).next().isSome()"), Type::Bool);
    assert_eq!(
        result("[1,2].popOption()"),
        Type::Applied("Option".into(), vec![Type::Int])
    );
    assert_eq!(
        result("{\"a\":1}.getOption(\"a\")"),
        Type::Applied("Option".into(), vec![Type::Int])
    );
    assert_eq!(result("{\"a\":1}.get(\"a\")"), Type::Any);
    let count = "class Count {}; impl Iterator for Count { fn next()->Option<int>:None };";
    succeeds(&format!("{count} for n in Count() {{let x:int=n}}"));
    rejects(
        &format!("{count} for n in Count() {{let x:str=n}}"),
        "found type int",
    );
    succeeds(
        "class Seq {}; impl Iterable for Seq {fn iter()->Iterator<int>:range(1,4)}; for n in Seq() {let x:int=n}",
    );
    rejects("for n in 2 {print(n)}", "not iterable");
    rejects(
        "class C {fn next()->Option<int>:None}; for n in C() {print(n)}",
        "not iterable",
    );
}

#[test]
fn generic_callbacks_are_instantiated_against_their_call_site() {
    let source = "fn id<T>(v:T)->T:v; fn apply<X,Y>(f:fn(X)->Y, value:X)->Y:f(value);";
    assert_eq!(result(&format!("{source} apply(id,42)")), Type::Int);
    assert_eq!(result(&format!("{source} apply(id,\"text\")")), Type::Str);
    assert_eq!(
        result(&format!("{source} Some(4).map(id)")),
        Type::Applied("Option".into(), vec![Type::Int])
    );
    rejects(
        &format!("{source} let x:str=apply(id,1)"),
        "expected type str",
    );
    succeeds("let f:fn()->int=|| {return 2; return \"dead\"}");
    succeeds("let item=if true: Some(2) else: None; let n:int=match item {Some(x):x+1 None:0}");
    succeeds("let item=if true: Ok(2) else: Err(\"s\"); let n:int=match item {Ok(x):x Err(_):0}");
    rejects(
        "let item=if true: Some(2) else: None; let n:str=match item {Some(x):x None:\"\"}",
        "expected type str",
    );
    rejects("let a=[1]; a[-1.0]", "int");
    succeeds("use host; host.array()[-1]");
}

#[test]
fn inferred_types_are_bounded_across_individually_shallow_bindings() {
    let mut deep = String::from("let x0=1\n");
    for i in 1..=95 {
        deep.push_str(&format!("let x{i}=[x{}]\n", i - 1));
    }
    rejects(&deep, "limit");
    let mut wide = String::from("fn pair<T>(item:T)->(T,T):(item,item)\nlet x0=1\n");
    for i in 1..=15 {
        wide.push_str(&format!("let x{i}=pair(x{})\n", i - 1));
    }
    rejects(&wide, "limit");
    let mut chain = String::from("class Root { fn read()->int:1 }\n");
    let mut previous = "Root".to_string();
    for i in 0..400 {
        chain.push_str(&format!("class C{i}:{previous} {{}}\n"));
        previous = format!("C{i}");
    }
    chain.push_str(&format!("{previous}().read()"));
    assert_eq!(result(&chain), Type::Int);
}

#[test]
fn erased_enum_receivers_and_assert_callback_arities_are_explicit() {
    succeeds("let x:Option=Some(1); let ok:bool=x.isSome(); let n:Option<int>=x");
    succeeds(
        "let verify:fn(bool)=assert; verify(true); let explain:fn(bool,str)=assert; explain(true,\"ok\")",
    );
    rejects(
        "let verify:fn(bool)=assert; verify(true,\"ok\")",
        "arguments",
    );
}
