//! Static module boundaries, host adapters and owner identity.
use std::collections::HashMap;
use u_syntax::InterfaceProgram;
use u_types::{Analysis, ModuleExports, Type};

type Graph = HashMap<String, ModuleExports>;

fn exports(name: &str, source: &str, modules: &Graph) -> ModuleExports {
    let program = u_syntax::parse(name, source).unwrap();
    u_types::check_module(&program, name, source, &[], modules)
        .unwrap_or_else(|e| panic!("in {name}: {e}"))
}
fn analyze(source: &str, modules: &Graph, interfaces: &[InterfaceProgram]) -> Analysis {
    let program = u_syntax::parse("main.u", source).unwrap();
    u_types::analyze(&program, "main.u", source, interfaces, modules)
}
fn ok(source: &str, modules: &Graph, interfaces: &[InterfaceProgram]) -> Type {
    let result = analyze(source, modules, interfaces);
    assert!(result.errors.is_empty(), "{:?}\n{source}", result.errors);
    result
        .expr_types
        .into_iter()
        .next_back()
        .map_or(Type::Unit, |(_, ty)| ty)
}
fn bad(source: &str, modules: &Graph, interfaces: &[InterfaceProgram], reason: &str) {
    let result = analyze(source, modules, interfaces);
    assert!(
        result.errors.iter().any(|e| e.message.contains(reason)),
        "expected {reason:?}, got {:?}\n{source}",
        result.errors
    );
}
fn ui(text: &str) -> InterfaceProgram {
    let interface = u_syntax::parse_interface("adapter.ui", text).unwrap();
    u_types::check_interface(&interface, "adapter.ui", text).unwrap();
    interface
}

#[test]
fn aliases_share_their_owner_but_distinct_modules_cannot_substitute_same_spelling() {
    let source = r#"
pub interface Marked { fn number() -> int }
pub class Box { let n=3 }
impl Marked for Box { fn number() -> int: self.n }
pub enum Color { Red Blue }
pub fn accept(input: Box) -> Box: input
pub fn get() -> Color: Red
"#;
    let left = exports("left.u", source, &Graph::new());
    let right = exports("right.u", source, &Graph::new());
    let graph = Graph::from([
        ("left".into(), left.clone()),
        ("again".into(), left),
        ("right".into(), right),
    ]);
    ok(
        r#"
use left
use again
use left.Color as Shade
use left.Box as Item
use left.Marked as Contract
let x: left.Box = again.Box()
let y: Item = left.accept(x)
let color: Shade = Shade.Red
let mark: Contract = y
let items: [left.Box] = [x]
fn same(v: any) -> Item: v
let tones: Option<Shade> = Some(left.get())
let n = match color { Shade.Red: same(items[0]).n Shade.Blue: 0 }
(n,mark.number(),tones,color == left.get())
"#,
        &graph,
        &[],
    );
    for expr in [
        "let x:left.Box=right.Box()",
        "let x:left.Color=right.Red",
        "let x:Option<left.Color>=Some(right.Red)",
        "let f:fn(left.Box)->left.Box=right.accept",
        "left.accept(right.Box())",
        "let values:[left.Box]=[right.Box()]",
    ] {
        let source = format!("use left; use right; {expr}");
        let result = analyze(&source, &graph, &[]);
        assert!(
            result
                .errors
                .iter()
                .any(|e| e.message.contains("left.u") && e.message.contains("right.u")),
            "{:?} in {source}",
            result.errors
        );
    }
    bad(
        "use left; use right; let x:left.Marked=right.Box()",
        &graph,
        &[],
        "Marked",
    );
    bad(
        "use left; use right; match left.Red {right.Color.Red:1 _:0}",
        &graph,
        &[],
        "does not belong",
    );
    bad(
        "use left.Box; impl Neg for Box {fn neg()->int:1}",
        &graph,
        &[],
        "imported",
    );
}

#[test]
fn aliases_grouped_names_wildcards_and_reexports_preserve_capabilities() {
    let source = r#"
pub let count=1
pub const fixed="immutable"
pub fn twice(n:int)->int:n*2
pub enum Choice { SomeNumber(int) Empty }
let hidden=true
class Private { fn answer()->int:42 }
pub fn privateValue()->Private:Private()
"#;
    let child = exports("child.u", source, &Graph::new());
    let root = exports(
        "root.u",
        "pub mod child",
        &Graph::from([("child".into(), child.clone())]),
    );
    let graph = Graph::from([("root".into(), root), ("child".into(), child)]);
    assert_eq!(
        ok(
            "use root; root.child.count=2; root.child.twice(2)",
            &graph,
            &[]
        ),
        Type::Int
    );
    assert_eq!(
        ok(
            "use root.child as lib; let v:lib.Choice=lib.Empty; match v {lib.Choice.SomeNumber(i):i lib.Empty:0}",
            &graph,
            &[]
        ),
        Type::Int
    );
    assert_eq!(
        ok(
            "use child.{count as n, twice as scale}; n++; scale(n)",
            &graph,
            &[]
        ),
        Type::Int
    );
    assert_eq!(
        ok(
            "use child.*; let val:Choice=SomeNumber(4); match val {SomeNumber(v):v Empty:0}",
            &graph,
            &[]
        ),
        Type::Int
    );
    assert_eq!(
        ok(
            "use child.{SomeNumber as Num, Empty as Blank}; match Num(5) {Num(n):n Blank:0}",
            &graph,
            &[]
        ),
        Type::Int
    );
    assert_eq!(
        ok("use child; child.privateValue().answer()", &graph, &[]),
        Type::Int
    );
    bad("use child; child.hidden", &graph, &[], "does not export");
    bad(
        "use child; let v:child.Private=child.privateValue()",
        &graph,
        &[],
        "unknown type",
    );
    bad("use child.fixed; fixed=\"bad\"", &graph, &[], "constant");
    bad(
        "use root; root.child.twice(\"bad\")",
        &graph,
        &[],
        "expected type int",
    );
    bad(
        "use child.twice; twice(\"bad\")",
        &graph,
        &[],
        "expected type int",
    );
    bad("mod missing", &graph, &[], "not found");
}

#[test]
fn interfaces_are_checked_as_contracts_including_nominal_result_identity() {
    let other = exports("other.u", "pub class Box {}", &Graph::new());
    let graph = Graph::from([("other".into(), other)]);
    let data = exports(
        "data.u",
        "use other; pub class Box {let n=1 fn get()->int:self.n}; pub fn local()->Box:Box(); pub fn external()->other.Box:other.Box(); pub let value=1",
        &graph,
    );
    data.validate_interface(&ui(
        "module data\nclass Box {\nlet n:int\nfn get()->int\n}\nfn local()->Box\nlet value:int",
    ))
    .unwrap();
    for mismatch in [
        "fn local()->str",
        "fn missing()",
        "class Box { fn get()->str }",
        "class Box { const n:int }",
        "class Box {}\nfn external()->Box",
        "const value:int",
    ] {
        assert!(
            data.validate_interface(&ui(&format!("module data\n{mismatch}")))
                .is_err(),
            "{mismatch}"
        );
    }
    let source = "module bad\nfn f(x:Missing)->Missing\n";
    let interface = u_syntax::parse_interface("bad.ui", source).unwrap();
    let error = u_types::check_interface(&interface, "bad.ui", source).unwrap_err();
    assert_eq!(error.span.offset(), source.find("Missing").unwrap());
}

#[test]
fn host_interfaces_retain_known_attributes_and_defer_host_protocols() {
    let interface = ui(r#"module vendor
class Vector<Item> {
    const size: int
    fn first() -> Item
}
fn make<Item>(values:[Item])->Vector<Item>
fn fold(values:(int,int), operation:fn(int,int)->int)->int
"#);
    let interfaces = &[interface];
    let graph = Graph::new();
    assert_eq!(
        ok(
            "use vendor.make as wrap; [1].wrap().first()",
            &graph,
            interfaces,
        ),
        Type::Int
    );
    bad(
        "use vendor.fold; [1].fold(|x,y|x+y)",
        &graph,
        interfaces,
        "expected type",
    );
    // A Python receiver retains its own method even when a U function
    // with that name is in scope.
    assert_eq!(
        ok(
            "use vendor; fn first(v:any)->str:\"shadow\"; vendor.make([1]).first()",
            &graph,
            interfaces,
        ),
        Type::Int
    );
    assert_eq!(
        ok(
            "use vendor as host; let v:host.Vector<int>=host.make([1]); v.first()",
            &graph,
            interfaces
        ),
        Type::Int
    );
    assert_eq!(
        ok(
            "use vendor.make as make; let v:Vector<int>=make([1]); v.size",
            &graph,
            interfaces
        ),
        Type::Int
    );
    assert_eq!(
        ok(
            "use vendor.*; fold((1,2),|x:int,y:int|x+y)",
            &graph,
            interfaces
        ),
        Type::Int
    );
    ok(
        r#"
use vendor as host
let data: Vector<int> = host.make([1,2])
let n:int=len(data)
let selected=data[0,:]
data[1]=data[0]
let output=data @ data
let weighted=2 ** data + -data
assert(data)
if data { print(output) }
for element in data {print(element)}
data(n:3)
"#,
        &graph,
        interfaces,
    );
    bad(
        "use vendor; vendor.make([1]).size=2",
        &graph,
        interfaces,
        "writable",
    );
    bad(
        "use vendor; vendor.make([1]).missing",
        &graph,
        interfaces,
        "no member",
    );
    bad(
        "use vendor; let s:str=vendor.make([1]).first()",
        &graph,
        interfaces,
        "expected type str",
    );
    bad(
        "use vendor.fold; fold((1,\"a\"),|x:int,y:int|x+y)",
        &graph,
        interfaces,
        "expected type",
    );
    bad("mod vendor", &graph, interfaces, "not found");
}

#[test]
fn imported_host_types_are_scoped_and_ambiguous_ones_require_qualification() {
    let interfaces = [
        ui("module a\nclass Box {}\nfn make()->Box"),
        ui("module b\nclass Box {}\nfn make()->Box"),
    ];
    let graph = Graph::new();
    ok(
        "use a; use b; let x:a.Box=a.make(); let y:b.Box=b.make()",
        &graph,
        &interfaces,
    );
    bad(
        "use a; use b; let x:Box=a.make()",
        &graph,
        &interfaces,
        "ambiguous",
    );
    bad(
        "if true { use a }; let x:Box=()",
        &graph,
        &interfaces,
        "unknown type",
    );
    bad(
        "use a; use b; let x:a.Box=b.make()",
        &graph,
        &interfaces,
        "a.ui",
    );
}

#[test]
fn explicit_dynamic_imports_supply_qualified_opaque_types_without_host_access() {
    let graph = Graph::new();
    for (source, path) in [
        (
            "use torch; fn loss(x: torch.Tensor) -> torch.Tensor: x.pow(2); loss(torch.ones(3))",
            "torch.Tensor",
        ),
        (
            "use numpy as np; fn f(x:np.ndarray)->np.ndarray:x @ x; f(np.zeros(2))",
            "numpy.ndarray",
        ),
        (
            "use vendor.Widget; let x:Widget=Widget(); x",
            "vendor.Widget",
        ),
        ("use vendor.Widget as W; let x:W=W(); x", "vendor.Widget"),
        (
            "use vendor.{sub as s, sub.{Widget as W}}; fn f(x:W)->s.Widget:x; f(W())",
            "vendor.sub.Widget",
        ),
        (
            "use vendor as v; let x:v.sub.Widget=v.read(); x",
            "vendor.sub.Widget",
        ),
    ] {
        assert_eq!(
            ok(source, &graph, &[]),
            Type::Named(path.into()),
            "{source}"
        );
    }
    ok(
        r#"
use vendor as v
let x:v.Tensor=v.make()
let p:v.nn.Parameter=v.parameter()
fn consume(x:v.Tensor)->v.Tensor: x
consume(p)
x.item = 3
x[:, 1] = x.attr
x.custom(1, label: 2)
let length:int=len(x)
for item in x { item }
if x { x(1) }
let text:str=f"{x:custom}"
"#,
        &graph,
        &[],
    );
    bad(
        "use vendor; let x:vendor.Tensor=vendor.make(); x.foo(missing)",
        &graph,
        &[],
        "unknown variable",
    );
    bad(
        "use vendor; let x:vendor.Tensor=vendor.make(); x.foo(a:1,a:2)",
        &graph,
        &[],
        "duplicate named",
    );
}

#[test]
fn dynamic_annotations_are_lexical_and_require_an_explicit_import() {
    let graph = Graph::new();
    for source in [
        "fn f(x:vendor.Tensor) {}",
        "fn f(x:vendor.Tensor) {}; use vendor",
        "use vendor; fn f(x:Tensor) {}",
        "use vendor; fn f(x:vendor) {}",
        "use vendor.*; fn f(x:Tensor) {}",
        "use vendor.*; fn f(x:vendor.Tensor) {}",
        "use vendor as v; fn f(x:vendor.Tensor) {}",
        "use vendor.{Item as I}; fn f(x:Item) {}",
        "use vendor; let v=vendor; fn f(x:v.Tensor) {}",
        "let v:any=(); fn f(x:v.Tensor) {}",
        "if true {use vendor}; fn f(x:vendor.Tensor) {}",
        "use vendor; if true {let vendor:any=1; fn f(x:vendor.Tensor) {}}",
        "use vendor; fn f(vendor:any) {let x:vendor.Tensor=vendor.make()}",
        "use vendor.Item as I; if true {let I:any=1; fn f(x:I) {}}",
        "use vendor; fn f<vendor>(x:vendor.Tensor) {}",
    ] {
        bad(source, &graph, &[], "unknown type");
    }
    bad(
        "use vendor; fn f(x:vendor.Tensor<float>) {}",
        &graph,
        &[],
        "require a `.ui` declaration",
    );
    bad(
        "use vendor.Base; fn f(x:Base) {}; class Derived:Base {}",
        &graph,
        &[],
        "unknown or invalid superclass",
    );
    bad(
        "use vendor; let x:vendor.Image=3",
        &graph,
        &[],
        "expected type vendor.Image",
    );
    bad(
        "use vendor; fn f(x:vendor.Image)->int:x",
        &graph,
        &[],
        "expected type int",
    );
    bad(
        "use vendor; class Local {}; fn f(x:vendor.Image)->Local:x",
        &graph,
        &[],
        "expected type Local",
    );
    ok(
        "use vendor; let raw:any=1; let x:vendor.Image=raw",
        &graph,
        &[],
    );
    ok(
        "use vendor.Item as I; fn id<I>(x:I)->I:x; let value:int=id(3)",
        &graph,
        &[],
    );
    ok(
        "use vendor; if true {class vendor {}; let x:vendor=vendor()}; fn f(x:vendor.Image) {}",
        &graph,
        &[],
    );
}

#[test]
fn known_module_prefixes_and_declared_members_stay_closed() {
    let graph = Graph::from([(
        "project".into(),
        exports("project.u", "pub class Item {}", &Graph::new()),
    )]);
    let interfaces = [
        ui("module lib\nclass Item {const size:int}"),
        ui("module pkg.api\nclass Item {const size:int}"),
    ];
    for source in [
        "use project; fn f(x:project.Missing) {}",
        "use project.deep.Missing as X; fn f(x:X) {}",
        "use lib; fn f(x:lib.Missing) {}",
        "use lib.deep.Missing; fn f(x:Missing) {}",
        "use pkg; fn f(x:pkg.api.Missing) {}",
        "use pkg; fn f(x:pkg.api.deeper.Missing) {}",
        "use pkg; fn f(x:pkg.api) {}",
    ] {
        bad(source, &graph, &interfaces, "unknown type");
    }
    for source in [
        "use project; fn f(x:project.Item):x.missing",
        "use lib; fn f(x:lib.Item):x.missing",
        "use pkg as p; fn f(x:p.api.Item):x.missing",
    ] {
        bad(source, &graph, &interfaces, "no member");
    }
    ok(
        "use pkg; fn f(x:pkg.api.Item)->int:x.size",
        &graph,
        &interfaces,
    );
    bad(
        "use lib; use vendor; fn f(x:vendor.Image)->lib.Item:x",
        &graph,
        &interfaces,
        "expected type Item",
    );
}

#[test]
fn opaque_types_cross_u_exports_and_keep_canonical_call_metadata() {
    let api = exports(
        "api.u",
        "use vendor.sub.Item as I; pub fn read(x:I)->I:x",
        &Graph::new(),
    );
    let graph = Graph::from([("api".into(), api)]);
    let source = "use api; use vendor as v; let raw:any=v.get(); let x=api.read(raw); x.open(); api.read(...[x])";
    let checked = analyze(source, &graph, &[]);
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
    let expected = Type::Named("vendor.sub.Item".into());
    assert_eq!(checked.expr_types.last().unwrap().1, expected);
    assert_eq!(checked.argument_types.len(), 1);
    assert_eq!(checked.argument_types[0].1, expected);
    assert_eq!(checked.call_contracts.len(), 1);
    let mut slots = checked.call_contracts.values().next().unwrap().matcher();
    assert_eq!(slots.next_type(None).unwrap(), &expected);
    slots.finish().unwrap();
    bad(
        "use api; api.read(false)",
        &graph,
        &[],
        "expected type vendor.sub.Item",
    );
    bad(
        "use api; fn f(x:vendor.sub.Item) {}",
        &graph,
        &[],
        "unknown type",
    );
}

#[test]
fn optional_positional_and_keyword_only_host_arguments_bind_to_declared_slots() {
    let interfaces = [ui(r#"module toolkit
fn transform(x:int, /, offset:int=..., *, scale:float=..., label:str) -> float
fn choose<T>(first:T, second:T=..., *, fallback:T=...) -> T
fn constant(x:int=..., /) -> int
class Reader {
    fn init(path:str, /, *, binary:bool=...)
    fn read(n:int=..., *, offset:int=...) -> str
}
"#)];
    let graph = Graph::new();
    let base = "use toolkit as api; ";
    for expr in [
        "api.transform(2,label:\"a\")",
        "api.transform(2,1,label:\"a\",scale:2.0)",
        "api.transform(2,scale:2.0,label:\"a\",offset:1)",
        "let f=api.transform; f(2,label:\"a\")",
    ] {
        assert_eq!(
            ok(&format!("{base}{expr}"), &graph, &interfaces),
            Type::Float
        );
    }
    for expr in [
        "api.constant()",
        "api.constant(2)",
        "api.choose(1)",
        "api.choose(1,fallback:2)",
    ] {
        assert_eq!(ok(&format!("{base}{expr}"), &graph, &interfaces), Type::Int);
    }
    assert_eq!(
        ok(
            "use toolkit.choose as pick; pick(\"a\",fallback:\"b\")",
            &graph,
            &interfaces
        ),
        Type::Str
    );
    assert_eq!(
        ok(
            "use toolkit.*; Reader(\"path\").read(offset:1)",
            &graph,
            &interfaces
        ),
        Type::Str
    );
    assert_eq!(
        ok(
            "use toolkit; let r=toolkit.Reader(\"path\",binary:true); let read=r.read; read()",
            &graph,
            &interfaces
        ),
        Type::Str
    );
    for (expr, problem) in [
        ("api.transform(x:2,label:\"ok\")", "positional-only"),
        ("api.transform(2,1,3.0,label:\"ok\")", "keyword-only"),
        (
            "api.transform(2)",
            "missing required keyword-only argument `label`",
        ),
        (
            "api.transform(label:\"ok\")",
            "missing required argument `x`",
        ),
        ("api.transform(2,label:2)", "expected type str"),
        (
            "api.transform(2,scale:\"bad\",label:\"ok\")",
            "expected type float",
        ),
        ("api.transform(2,1,offset:3,label:\"ok\")", "more than once"),
        (
            "api.transform(2,label:\"ok\",unknown:true)",
            "unknown named argument",
        ),
        (
            "api.transform(2,label:\"a\",label:\"b\")",
            "duplicate named argument",
        ),
        ("api.choose(1,fallback:\"str\")", "expected type int"),
        ("api.constant(1,2)", "at most"),
        ("api.constant(x:1)", "positional-only"),
        ("api.Reader(path:\"file\")", "positional-only"),
        ("api.Reader(\"file\",true)", "keyword-only"),
        ("api.Reader(\"file\").read(1,2)", "keyword-only"),
        (
            "api.Reader(\"file\").read(offset:\"bad\")",
            "expected type int",
        ),
    ] {
        bad(&format!("{base}{expr}"), &graph, &interfaces, problem);
    }
}

#[test]
fn host_defaults_are_projected_only_onto_compatible_positional_callbacks() {
    let graph = Graph::new();
    let interfaces = [ui(
        "module api\nfn inc(x:int, /, *, amount:int=...)->int\nfn required(x:int, *, units:str)->int\nfn optional(x:int=...)->int",
    )];
    let source = "use api; fn apply(f:fn(int)->int)->int:f(1);";
    for expr in [
        "apply(api.inc)",
        "let g:fn(int)->int=api.inc; g(1)",
        "let g:fn()->int=api.optional; g()",
    ] {
        assert_eq!(
            ok(&format!("{source}{expr}"), &graph, &interfaces),
            Type::Int
        );
    }
    for expr in [
        "apply(api.required)",
        "let g:fn(int)->int=api.required",
        "let g:fn(int,int)->int=api.inc",
        "let g:fn()->int=api.inc",
    ] {
        bad(
            &format!("{source}{expr}"),
            &graph,
            &interfaces,
            "positional callback",
        );
    }
    let source = exports("api.u", "pub fn inc(x:int)->int:x+1", &graph);
    let promised = ui("module api\nfn inc(x:int=...)->int");
    assert!(
        source
            .validate_interface(&promised)
            .unwrap_err()
            .contains("defaults")
    );
}

#[test]
fn a_project_attributes_interface_errors_only_to_the_declaration_file() {
    let source = "use broken; broken.get()";
    let text = "module broken\nfn get()->MissingType";
    let interface = u_syntax::parse_interface("broken.ui", text).unwrap();
    let error = u_types::check_interface(&interface, "broken.ui", text).unwrap_err();
    assert_eq!(error.span.offset(), text.find("MissingType").unwrap());
    let program = u_syntax::parse("main.u", source).unwrap();
    let interfaces = [interface];
    let standalone =
        u_types::check_with_interfaces(&program, "main.u", source, &interfaces).unwrap_err();
    assert!(standalone.message.contains("MissingType"));
    let project = analyze(source, &Graph::new(), &interfaces);
    assert!(project.errors.is_empty());
}

#[test]
fn conformance_reports_the_specific_declaration_or_member_in_source_order() {
    let inherited = exports(
        "data.u",
        "class Base {let n=1 fn get()->int:self.n}; pub class Box:Base {}",
        &Graph::new(),
    );
    inherited
        .validate_interface_spanned(&ui("module data\nclass Box {let n:int\nfn get()->int}"))
        .unwrap();
    let data = exports(
        "data.u",
        "pub class Box {let n=1 fn get()->int:self.n}; pub let number=1",
        &Graph::new(),
    );
    for (declaration, highlight) in [
        ("let number:str", "let number:str"),
        ("fn missing()", "fn missing()"),
        ("class Absent {}", "class Absent {}"),
        ("class Box { fn get()->str\nconst n:int }", "fn get()->str"),
        ("class Box { let n:str\nfn get()->str }", "let n:str"),
        (
            "class Box { fn get()->int\nconst extra:int }",
            "const extra:int",
        ),
        ("class Box { fn other() }", "fn other()"),
        ("class Box { let n:Missing }", "Missing"),
    ] {
        let text = format!("module data\n{declaration}");
        let interface = u_syntax::parse_interface("data.ui", &text).unwrap();
        let (site, message) = data.validate_interface_spanned(&interface).unwrap_err();
        assert_eq!(&text[site], highlight, "{message}");
        assert_eq!(data.validate_interface(&interface).unwrap_err(), message);
    }
}

#[test]
fn typed_variadics_check_each_extra_value_and_keep_required_labels() {
    let interfaces = [ui(r#"module host
fn collect(*items: int) -> [int]
fn labels(**tags: str) -> int
fn mixed(x: int, /, count: int = ..., *xs: float, label: str, trim: bool = ..., **options: bool) -> str
fn generic<T>(*items: T, **named: T) -> T
fn dynamic(*args: any, **kwargs: any) -> any
class Bag<Item> {
    fn init(*items: Item)
    fn add(*items: Item, exact: bool = ..., **named: Item) -> Item
}
"#)];
    let graph = Graph::new();
    for (expr, expected) in [
        ("host.collect()", Type::Array(Box::new(Type::Int))),
        ("host.collect(1,2,3)", Type::Array(Box::new(Type::Int))),
        ("host.labels()", Type::Int),
        ("host.labels(foo:\"one\",bar:\"two\")", Type::Int),
        ("host.mixed(0,label:\"a\")", Type::Str),
        (
            "host.mixed(0,1,3.0,4,trim:true,label:\"a\",fast:false,quiet:true)",
            Type::Str,
        ),
        // A positional-only parameter and either variadic parameter name
        // can still occur as independent keys in the **options dictionary.
        (
            "host.mixed(2,label:\"a\",x:true,xs:false,options:true)",
            Type::Str,
        ),
        ("host.generic()", Type::Any),
        ("host.generic(1,2,a:3,b:4)", Type::Int),
        ("host.generic(alpha:\"a\",beta:\"b\")", Type::Str),
        ("host.dynamic(1,2.0,[3],first:(1,),second:true)", Type::Any),
        (
            "let v=host.Bag(1,2); let add=v.add; add(3,4,exact:true,c:5)",
            Type::Int,
        ),
    ] {
        assert_eq!(
            ok(&format!("use host; {expr}"), &graph, &interfaces),
            expected
        );
    }
    for (expr, problem) in [
        ("host.collect(1,2,\"bad\")", "expected type int"),
        ("host.collect(items:1)", "unknown named argument"),
        ("host.labels(1)", "at most 0 positional"),
        ("host.labels(a:\"ok\",b:42)", "expected type str"),
        (
            "host.labels(a:\"ok\",a:\"again\")",
            "duplicate named argument",
        ),
        (
            "host.mixed(2,3,4)",
            "missing required keyword-only argument `label`",
        ),
        (
            "host.mixed(x:true,label:\"a\")",
            "missing required argument `x`",
        ),
        ("host.mixed(2,3,count:4,label:\"a\")", "more than once"),
        (
            "host.mixed(2,3,4.0,\"bad\",label:\"a\")",
            "expected type float",
        ),
        ("host.mixed(2,label:true)", "expected type str"),
        ("host.mixed(2,label:\"a\",trim:1)", "expected type bool"),
        ("host.mixed(2,label:\"a\",extra:42)", "expected type bool"),
        ("host.generic(1,2,third:\"bad\")", "expected type int"),
        ("host.generic(first:\"ok\",second:3)", "expected type str"),
        ("host.dynamic(1,missing,true)", "unknown variable"),
        ("host.Bag(1,\"bad\")", "expected type int"),
        ("host.Bag(1).add(2,last:\"bad\")", "expected type int"),
    ] {
        bad(&format!("use host; {expr}"), &graph, &interfaces, problem);
    }
}

#[test]
fn argument_type_evidence_uses_the_whole_argument_and_resolved_element_type() {
    let interfaces = [ui(r#"module host
class Batch {
    fn init(*data: float, size: int, **flags: bool)
    fn merge<T>(first: T, /, *tail: T, name: str = ..., **options: float) -> T
}
"#)];
    let source = r#"use host.Batch as B
let batch = B(1, 2, size: 3, lazy: true)
let combine = batch.merge
combine("a", "b", "c", alpha: 4, name: "d", first: 5)
use unknown
unknown.dynamic(6)"#;
    let analysis = analyze(source, &Graph::new(), &interfaces);
    assert!(analysis.errors.is_empty(), "{:?}", analysis.errors);
    let mut evidence = analysis.argument_types;
    evidence.sort_by_key(|(span, _)| span.start);
    let actual = evidence
        .into_iter()
        .map(|(span, ty)| (&source[span], ty))
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            ("1", Type::Float),
            ("2", Type::Float),
            ("size: 3", Type::Int),
            ("lazy: true", Type::Bool),
            ("\"a\"", Type::Str),
            ("\"b\"", Type::Str),
            ("\"c\"", Type::Str),
            ("alpha: 4", Type::Float),
            ("name: \"d\"", Type::Str),
            ("first: 5", Type::Float)
        ]
    );
}

#[test]
fn variadics_project_to_fixed_callbacks_but_never_match_fixed_interface_contracts() {
    let graph = Graph::new();
    let interfaces = [ui(r#"module host
fn sum(*numbers: int, initial: int = ..., **metadata: str) -> int
fn required(*numbers: int, title: str) -> int
fn named(**kwargs: int) -> int
fn first<T>(*values: T) -> T
"#)];
    for expr in [
        "let f:fn()->int=host.sum; f()",
        "let f:fn(int,int,int)->int=host.sum; f(1,2,3)",
        "let f:fn(int,int)->int=host.first; f(1,2)",
        "fn invoke(f:fn(int,int)->int)->int:f(1,2); invoke(host.sum)",
        "let f:fn()->int=host.named; f()",
        "let f:fn(int,int)->int=|x:int,y:int|x+y; f=host.sum; f(1,2)",
        "fn select()->fn(int,int)->int:host.sum; select()(1,2)",
        "fn select()->fn(int,int)->int {return host.sum}; select()(1,2)",
        "let f=if true {host.sum} else {host.sum}; f(1,2,3,4,title:\"a\")",
        "let f=match Some(1) {Some(x):host.sum None:host.sum}; f(1,2,3,4)",
    ] {
        assert_eq!(
            ok(&format!("use host; {expr}"), &graph, &interfaces),
            Type::Int
        );
    }
    for (expr, problem) in [
        ("let f:fn(int)->int=host.named", "positional callback"),
        ("let f:fn(int)->int=host.required", "positional callback"),
        ("let f:fn(int,str)->int=host.sum", "expected type"),
        ("let f:fn(str)->int=host.first", "expected type"),
        (
            "fn select()->fn(int)->int {host.named}",
            "positional callback",
        ),
        (
            "fn select()->fn(int)->int {return host.named}",
            "positional callback",
        ),
        (
            "let f:fn(int)->int=|x:int|x; f=host.named",
            "positional callback",
        ),
        ("let f=host.sum; f=host.named", "parameter kinds"),
    ] {
        bad(&format!("use host; {expr}"), &graph, &interfaces, problem);
    }
    let actual = exports(
        "host.u",
        "pub fn sum(numbers:int)->int:numbers; pub class C {fn f(x:int)->int:x}",
        &graph,
    );
    for declaration in [
        "fn sum(*numbers:int)->int",
        "fn sum(**numbers:int)->int",
        "class C { fn f(*x:int)->int }",
    ] {
        let promised = ui(&format!("module host\n{declaration}"));
        assert!(
            actual
                .validate_interface(&promised)
                .unwrap_err()
                .contains("parameter kinds")
        );
    }
}

#[test]
fn generated_interface_class_names_use_the_same_reserved_set_as_the_checker() {
    for name in [
        "int", "float", "bool", "str", "any", "dict", "Array", "Dict", "Iterator", "Option",
        "Result", "Tensor", "Int", "Reader",
    ] {
        let source = format!("module api\nclass {name} {{}}");
        let declarations = u_syntax::parse_interface("api.ui", &source).unwrap();
        let reserved = u_types::reserved_class_name(name);
        assert_eq!(
            u_types::check_interface(&declarations, "api.ui", &source).is_err(),
            reserved,
            "{name}"
        );
    }
}

#[test]
fn a_host_initializer_can_be_bound_or_called_on_an_explicit_receiver() {
    let graph = Graph::new();
    let interfaces = [ui(r#"module api
class Box<T> {
    fn init(item:T, /, *values:T, label:str, **flags:bool)
}
class Simple {fn init(n:int)}
class Open {}
"#)];
    for expr in [
        "let b=api.Box(1,label:\"a\"); api.Box.__init__(b,2,3,label:\"b\",copy:true)",
        "let b=api.Box(1,label:\"a\"); b.__init__(2,3,label:\"b\")",
        "let b=api.Simple(1); let reset=api.Simple.__init__; reset(b,n:2)",
        "let b=api.Open(); api.Open.__init__(b,2,3,copy:true)",
        "fn initialize(instance:any) {api.Box.__init__(instance,1,label:\"a\")}; initialize(api.Open())",
    ] {
        assert_eq!(
            ok(&format!("use api; {expr}"), &graph, &interfaces),
            Type::Unit
        );
    }
    for (expr, message) in [
        ("api.Simple.__init__()", "missing required argument `self`"),
        (
            "api.Simple.__init__(self:api.Simple(1),n:2)",
            "positional-only",
        ),
        ("api.Simple.__init__(1,2)", "expected type Simple"),
        ("api.Simple.__init__(api.Open(),1)", "expected type Simple"),
        (
            "api.Simple.__init__(api.Simple(1),\"no\")",
            "expected type int",
        ),
        (
            "let b=api.Box(1,label:\"a\"); api.Box.__init__(b,\"bad\",label:\"b\")",
            "expected type int",
        ),
        (
            "let b=api.Box(1,label:\"a\"); b.__init__(2,\"bad\",label:\"b\")",
            "expected type int",
        ),
        (
            "let b=api.Box(1,label:\"a\"); api.Box.__init__(b,2)",
            "missing required keyword-only",
        ),
        (
            "class Local {fn init(){}}; Local.__init__(Local())",
            "no member",
        ),
        ("class Local {fn init(){}}; Local().__init__()", "no member"),
    ] {
        bad(&format!("use api; {expr}"), &graph, &interfaces, message);
    }
}
