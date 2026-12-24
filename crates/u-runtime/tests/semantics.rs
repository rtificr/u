use u_runtime::{Interpreter, RuntimeError, Value};
fn execute(vm: &mut Interpreter, text: &str) -> Result<Value, RuntimeError> {
    let program = u_syntax::parse("semantics.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    vm.run(&program, "semantics.u", text)
}
fn checked(text: &str) -> String {
    let program = u_syntax::parse("semantics.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    u_types::check(&program, "semantics.u", text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    Interpreter::default()
        .run(&program, "semantics.u", text)
        .unwrap_or_else(|e| panic!("{text}\n{e}"))
        .to_string()
}
fn reject(text: &str, message: &str) {
    let error = execute(&mut Interpreter::default(), text).unwrap_err();
    assert!(error.message.contains(message), "{text}\n{error}");
}

#[test]
fn inherited_field_defaults_observe_defining_scope_self_and_declaration_order() {
    assert_eq!(
        checked(
            r#"
let start = 20
class Base {
    let first = start
    let present = Some(self.first)
    let values = [1]
    fn get() -> int: self.first
}
class Child: Base {
    let second = self.first + optionOr(self.present, 0)
    fn get() -> int: super.get() + 2
}
let first = Child()
let second = Child()
let base: Base = first
first.values.push(9)
(first.second, base.get(), first.values, second.values)
"#
        ),
        "(40, 22, [1, 9], [1])"
    );
    reject("class Bad { fn go(self:int)->int: self }", "self");
    reject(
        "class B { let a = self.b; let b = 2 }\nB()",
        "unknown member",
    );
}

#[test]
fn lexical_capture_does_not_acquire_later_bindings() {
    let source = r#"
let n=1
fn make() -> any {
    fn read() -> int: n
    let n=100
    read
}
let f=make()
n=4
f()
"#;
    assert_eq!(checked(source), "4");
    reject(
        "fn get() -> int: future\nlet future=1\nget()",
        "unknown variable",
    );
    reject(
        "let value=1\nfn f()->int: value\nlet value=2",
        "duplicate binding",
    );
}

#[test]
fn explicit_operator_implementations_are_eager_and_must_match_the_interface() {
    let source = r#"
let n=0
class Number {}
impl Neg for Number { fn neg() -> int: 42 }
impl Not for Number { fn not() -> bool: false }
impl Or for Number { fn or(other: int) -> int: other+42 }
impl MatMul for Number { fn matmul(other: int) -> int: other*2 }
impl Pow for Number { fn pow(other: int) -> int: other + 1 }
let x=Number()
let one=1
(-x,!x,x || n++,n,one.add(2),x @ 3,x ** 2)
"#;
    assert_eq!(checked(source), "(42, false, 42, 1, 3, 6, 3)");
    reject(
        "class Bad { fn add(other:int)->int: 1 }\nBad()+4",
        "invalid operands",
    );
    reject(
        "class Bad {}\nimpl Eq for Bad { fn eq(other: Bad) -> int: 42 }",
        "signature",
    );
    reject(
        "class Bad {}\nimpl Add for Bad { fn add() -> int: 1 }",
        "signature",
    );
    reject(
        "class Bad {}\nimpl Add for Bad { fn add(other:int) -> int: 1 }\nimpl Add for Bad { fn add(other:int) -> int: 2 }",
        "duplicate",
    );
    reject(
        "class Bad {}\nimpl Missing for Bad { fn add(other:int)->int:1 }",
        "unknown interface",
    );
}

#[test]
fn decorators_evaluate_factories_top_down_and_apply_in_reverse_order() {
    let source = r#"
let order=""
fn outer() -> any {
    order = order + "A"
    |v: any| { order = order + "a"; v }
}
fn inner() -> any {
    order = order + "B"
    |v: any| { order = order + "b"; v }
}
@outer()
@inner()
let decorated=2
fn record(v:any) -> any { order = order + "x"; v }
@record
fn f() -> int: 3
@record
class C {}
@record
enum Color { Red Blue }
(order,decorated,f(),C(),Color.Red)
"#;
    assert_eq!(
        execute(&mut Interpreter::default(), source)
            .unwrap()
            .to_string(),
        "(ABbaxxx, 2, 3, <C>, Red)"
    );
    reject(
        "@lang(\"print\")\nfn print(value:any) -> int",
        "incompatible",
    );
    reject(
        "fn identity(v:any) -> any:v\nclass C { @identity fn f(){} }",
        "not supported",
    );
    reject(
        "fn identity(v:any) -> any:v\n@identity interface C {}",
        "not supported",
    );
}

#[test]
fn enum_variants_bind_exact_receivers_and_preserve_discriminators_and_fields() {
    let source = r#"
enum Pair: str {
    "ready": Ready
    "coords": Coordinates { x:int, y:int }
    fn sum(value: Pair) -> int {
        match value { Pair.Coordinates(a,b): a+b _: 0 }
    }
    fn zero() -> int: 0
}
let p = Pair.Coordinates(y: 2, x: 1)
(Pair.Ready.sum(),p.sum(),Pair.sum(p),Pair.zero(),p.discriminator,match p { Pair.Coordinates(_,y):y _:0 })
"#;
    assert_eq!(checked(source), "(0, 3, 3, 0, coords, 2)");
    reject(
        "enum Pair { Point(int,int) }\nmatch Point(1,2) { Point(x,x): x }",
        "duplicate pattern",
    );
    reject(
        "enum Pair { Point(int,int) }\nmatch Point(1,2) { Point(_,_): _ }",
        "unknown variable",
    );
    reject(
        "enum State { On fn test() -> int: 1 }\nOn.test()",
        "instance method",
    );
    reject("enum State { On }\nenum Other { On }", "duplicate binding");
    reject(
        "enum Status: int { 1: On 1: Off }",
        "duplicate enum discriminator",
    );
    reject("enum Status: int { \"wrong\": On }", "does not match");
    reject("match Some(1) { _: 0 Some(x): x }", "wildcard");
}

#[test]
fn dynamic_values_are_checked_at_typed_storage_and_call_boundaries() {
    for text in [
        "let dynamic:any=\"bad\"\nlet n:int=dynamic",
        "let dynamic:any=\"bad\"\nlet n:int=1\nn=dynamic",
        "let dynamic:any=\"bad\"\nlet a:[int]=[]\na.push(dynamic)",
        "let dynamic:any=\"bad\"\nlet a:[int]=[1]\na[0]=dynamic",
        "let dynamic:any=\"bad\"\nlet a:[[int]]=[[1]]\na[0].push(dynamic)",
        "let dynamic:any=\"bad\"\nlet d:Dict<str,int>={}\nd[\"k\"]=dynamic",
        "let dynamic:any=\"bad\"\nlet d:dict<int,str>={}\nd[dynamic]=\"v\"",
        "let dynamic:any=\"bad\"\nlet option:Option<int>=Some(dynamic)",
        "let dynamic:any=\"bad\"\nlet pair:(int,str)=(dynamic,\"x\")",
        "let dynamic:any=\"bad\"\nclass C{ let n:int=dynamic }\nC()",
        "let dynamic:any=\"bad\"\nclass C{ let n:int=0 }\nlet c=C()\nc.n=dynamic",
        "fn identity(n:any)->int:n\nidentity(\"bad\")",
        "fn identity(n:int)->int:n\nidentity(\"bad\")",
        "let dynamic:any=|| \"bad\"\nlet callback:fn()->int=dynamic\ncallback()",
        "enum Error { Failure { code:int } }\nFailure(code:\"bad\")",
    ] {
        reject(text, "expected int");
    }
}

#[test]
fn promotion_covers_parameters_results_and_nested_storage() {
    assert_eq!(
        checked(
            r#"
fn half(n:float)->float: n / 2
fn converted()->float: 3
class C { let n:float=3 }
let a:[float]=[3]
let d:Dict<str,float>={"key":3}
let c=C()
c.n = 5
(half(3),converted()/2,c.n/2,a[0]/2,d["key"]/2)
"#
        ),
        "(1.5, 1.5, 2.5, 1.5, 1.5)"
    );
}

#[test]
fn generic_classes_preserve_concrete_field_and_method_contracts() {
    let source = r#"
let placeholder:any=()
class Box<Item> {
    let item: Item = placeholder
    fn init(item: Item) { self.item = item }
    fn get() -> Item { let local: Item = self.item; local }
    fn accept(other: Item) -> Item: other
}
fn identity<T>(v:T)->T { let local:T=v; local }
let b: Box<int> = Box(42)
"#;
    assert_eq!(
        checked(&format!("{source}\n(b.get(),b.accept(3),identity(7))")),
        "(42, 3, 7)"
    );
    for suffix in [
        "b.item=\"bad\"",
        "b.accept(\"bad\")",
        "let wrong:Box<int>=Box(\"bad\")",
    ] {
        reject(&format!("{source}\n{suffix}"), "expected int");
    }
}

#[test]
fn named_arguments_obey_declaration_order_and_linked_methods_are_positional_only() {
    assert_eq!(
        checked("fn sub(a:int,b:int)->int:a-b\n(sub(b:2,a:8),sub(8,b:2))"),
        "(6, 6)"
    );
    reject("fn sub(a:int,b:int)->int:a-b\nsub(a:8,2)", "precede");
    reject("fn sub(a:int,b:int)->int:a-b\nsub(8,a:2)", "duplicate");
    reject(
        "let f: fn(int)->int = |x:int| x\nf(arg0:1)",
        "unknown named",
    );
    reject("Some(value0:2)", "unknown named");
    reject("assert(condition:true)", "named arguments");
    assert_eq!(checked("assert(true,\"message\")"), "()");
}

#[test]
fn typed_references_validate_reads_writes_and_shared_containers() {
    assert_eq!(
        checked(
            r#"
let a: [int] = [1]
let shared: &[int] = &a
shared.push(2)
let item: &int = &a[0]
*item = 9
(a, *item)
"#
        ),
        "([9, 2], 9)"
    );
    assert_eq!(
        execute(
            &mut Interpreter::default(),
            "let a:any=[1]\nlet r:&[int]=&a\nr.push(2)\na"
        )
        .unwrap()
        .to_string(),
        "[1, 2]"
    );
    reject("let a:any=1\nlet r:&int=&a\na=\"bad\"\n*r", "expected int");
    reject("let a:any=1\nlet r:&int=&a\n*r=\"bad\"", "expected int");
    reject(
        "let a:any=[1]\nlet r:&[int]=&a\nr.push(\"bad\")",
        "expected int",
    );
    reject("let a:any=1\nlet r:&float=&a", "incompatible storage");
}

#[test]
fn typed_iterators_check_each_item_lazily_and_retain_the_underlying_cursor() {
    let source = r#"
let raw:any = range(1,10)
let typed: Iterator<float> = raw
let half = match typed.next() { Some(n): n / 2 None: 0.0 }
(half,raw.next())
"#;
    assert_eq!(checked(source), "(0.5, Some(2))");
    reject(
        "let it:any=range(1,4)\nlet typed:Iterator<str>=it\ntyped.next()",
        "expected str",
    );
    reject(
        "let it:any=range(1,4)\nlet typed:Iterator<str>=it\nfor x in typed { x }",
        "expected str",
    );
}

#[test]
fn repeated_generic_specialization_ignores_unrelated_types_in_a_signature() {
    let source = r#"
class A {}
class Box<Item> {
    fn init(item: Item) {}
    fn echo(item: Item) -> Item: item
}
fn echo(value: Box<int>, unrelated:A) -> int: value.echo(3)
let boxed: Box<int>=Box(1)
echo(boxed,A())
"#;
    assert_eq!(checked(source), "3");
}

#[test]
fn an_interface_named_call_is_distinct_from_callable_implementations() {
    let source = r#"
interface call { fn call() -> int }
class Example {}
impl call for Example { fn call() -> int: 42 }
let value = Example()
"#;
    assert_eq!(checked(&format!("{source}value.call()")), "42");
    reject(&format!("{source}value()"), "not callable");
}
