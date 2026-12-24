use std::path::Path;
use u_runtime::Interpreter;

fn run(text: &str) {
    let ast = u_syntax::parse("protocols.u", text).unwrap();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    u_python::configure(Some(&folder), None).unwrap();
    let mut vm = Interpreter::default();
    vm.set_foreign_module_loader(u_python::import_configured);
    vm.set_exception_handler(u_python::PythonExceptions);
    vm.run(&ast, "protocols.u", text)
        .unwrap_or_else(|e| panic!("{e:?}\n{text}"));
}

#[test]
fn explicit_protocols_are_distinct_from_typing_and_preserve_hook_order() {
    run(r#"
use conversion_probe.Probe
use operator
use builtins
let events:[str]=[]
fn visit(name:str) {events.append(name)}
fn require(n:int)->int:n
let x=Probe(visit)
let rejected=try {require(x); false} except {true}
assert(rejected && events==[])
assert(int(x)==12 && int("e",x)==14)
assert(float(x)==0.25 && str(x)=="pretty" && !bool(x))
assert(operator.is_(abs(x),x))
x.fail=true
let hit=try {abs(x); false} except builtins.LookupError as error {operator.is_(error,x.error)}
assert(hit)
assert(events==["int","index","float","str","bool","abs","abs"])
"#);
}

#[test]
fn python_strings_fractions_big_integers_and_callbacks() {
    run(r#"
use builtins
use fractions.Fraction
use interop_probe as p
let ratio = Fraction(-3,2)
assert(int(ratio)==-1 && float(ratio)==-1.5 && abs(ratio)==Fraction(3,2))
assert(str(ratio)=="-3/2")
let data=builtins.bytes([102,102])
assert(int(data,base:16)==255)
let large=builtins.int("9223372036854775808")
let overflow=try {int(large); false} except builtins.OverflowError {true}
assert(overflow && str(large)=="9223372036854775808")
assert(collect(builtins.map(int, ["+2","3","04"]))==[2,3,4])
assert(collect(builtins.map(abs, [-2,3,-4]))==[2,3,4])
let int_hook=try {int(p.TypedInt(3)); false} except builtins.AssertionError {true}
let float_hook=try {float(p.TypedFloat(3.5)); false} except builtins.AssertionError {true}
let str_hook=try {str(p.TypedString("test")); false} except builtins.AssertionError {true}
assert(int_hook && float_hook && str_hook)
"#);
}
