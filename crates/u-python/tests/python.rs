#[test]
fn grouped_managers_enter_in_order_and_unwind_on_each_control_path() {
    let source = r#"
use builtins
use contextlib
use io

let events: [str] = []
fn mark(name: str) { events.append("-" + name) }
fn watch(name: str) -> any {
    events.append("+" + name)
    let stack = contextlib.ExitStack()
    stack.callback(mark, name)
    stack
}
fn early() -> int {
    with (
        watch("outer"),
        contextlib.nullcontext((2, 3, 4)) as (first, ...tail),
        watch(str(first)),
        contextlib.nullcontext(sum(tail)) as result,
    ) {
        events.append("body")
        return result
    }
    0
}
assert(early() == 7)
assert(events == ["+outer", "+2", "body", "-2", "-outer"])
events.clear()

for i in range(4) {
    with (watch("loop"), watch(str(i))) {
        if i == 0: continue
        break
    }
}
assert(events == ["+loop", "+0", "-0", "-loop", "+loop", "+1", "-1", "-loop"])
events.clear()

let closed = io.StringIO()
closed.close()
let handled = try {
    with (watch("outer"), closed, watch("unreached")) { assert(false) }
    false
} except builtins.ValueError { true }
assert(handled && events == ["+outer", "-outer"])
events.clear()

let invalid = try {
    with (watch("left"), contextlib.nullcontext([1]) as (x, y), watch("right")) {}
    false
} except { true }
assert(invalid && events == ["+left", "-left"])
events.clear()

with (watch("kept"), contextlib.suppress(builtins.ValueError), watch("inner")) {
    builtins.int("not a number")
    events.append("unreached")
}
assert(events == ["+kept", "+inner", "-inner", "-kept"])
let label = "outside"
with (contextlib.nullcontext("in") as label, contextlib.nullcontext(label + "side") as label) {
    assert(label == "inside")
}
assert(label == "outside")

class Batch { let size = 2 }
let data = Batch()
with (
    contextlib.nullcontext(data) as target,
    contextlib.nullcontext((target, [data])) as (x, items),
) {
    let typed: Batch = target
    let first: Batch = x
    let samples: [Batch] = items
    typed.size += 1
    first.size += 2
    samples[0].size += 4
}
assert(data.size == 9)
"#;
    let program = u_syntax::parse("managers.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    interpreter.set_exception_handler(u_python::PythonExceptions);
    interpreter.run(&program, "managers.u", source).unwrap();
}

#[test]
fn bridge_aliases_share_identity_and_foreign_receivers_keep_python_lookup() {
    let source = r#"
use python
use builtins
use operator
use python.repr as show
assert(operator.is_(python.getRaw, python.get_raw))
assert(operator.is_(python.asFunction, python.as_function))
assert(operator.is_(python.ellipsis, builtins.Ellipsis))
assert("abc".show() == "'abc'")
assert(python.isInstance(3, builtins.int))
let math = python.importModule("math")
assert(math.sqrt(4) == 2.0)
fn count(value: any, item: int) -> int: 42
let numbers = python.callRaw(builtins.list, [1, 2, 1])
assert(numbers.count(1) == 2)
assert(numbers.count(3) == 0)
let result = python.tryCall(math.sqrt, -1)
assert(!result[0])
"#;
    let program = u_syntax::parse("camelCase.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    interpreter.run(&program, "camelCase.u", source).unwrap();
}

#[test]
fn python_introspection_matches_bound_and_qualified_u_methods() {
    let source = r#"
use python
use inspect
use builtins
let words = ["plum", "kiwi", "fig"]
let sortSignature = inspect.signature(Array::sort)
let unbound = sortSignature.parameters
assert(python.list(unbound) == ["self", "key", "reverse"])
assert(unbound["self"].kind == inspect.Parameter.POSITIONAL_ONLY)
assert(unbound["key"].kind == inspect.Parameter.KEYWORD_ONLY)
assert(python.list(inspect.signature(words.sort).parameters) == ["key", "reverse"])
assert(python.list(inspect.signature(str::split).parameters) == ["self", "sep", "maxSplit"])
assert(builtins.sorted(words, key: str::len) == ["fig", "plum", "kiwi"])
class Test {
    fn scale(x: int, factor: int = 2) -> int: x * factor
}
let scale = Test::scale
assert(python.list(inspect.signature(scale).parameters) == ["self", "x", "factor"])
assert(python.asFunction(scale)(Test(), 5) == 10)
"#;
    let program = u_syntax::parse("reflect.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    interpreter.run(&program, "reflect.u", source).unwrap();
}

#[test]
fn imports_and_calls_the_standard_library() {
    let math = u_python::import_module("math").unwrap();
    let sqrt = match math {
        u_runtime::Value::Foreign(value) => value.get_member("sqrt").unwrap(),
        _ => panic!("expected foreign module"),
    };
    let result = match sqrt {
        u_runtime::Value::Foreign(value) => value
            .call(u_runtime::foreign::CallArgs {
                positional: vec![u_runtime::Value::Int(81)],
                named: Default::default(),
            })
            .unwrap(),
        _ => panic!("expected foreign function"),
    };
    assert_eq!(result.to_string(), "9");
}

#[test]
fn u_use_imports_python_modules_and_mutates_python_attributes() {
    let source =
        "use types as t\nlet object = t.SimpleNamespace()\nobject.answer = 42\nobject.answer";
    let program = u_syntax::parse("test.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    assert_eq!(
        interpreter
            .run(&program, "test.u", source)
            .unwrap()
            .to_string(),
        "42"
    );
}

#[test]
fn u_use_imports_dotted_python_modules() {
    let source = "use xml.etree.ElementTree as element_tree\nelement_tree.Element(\"root\").tag";
    let program = u_syntax::parse("test.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    assert_eq!(
        interpreter
            .run(&program, "test.u", source)
            .unwrap()
            .to_string(),
        "root"
    );
}

#[test]
fn named_arguments_are_forwarded_to_python_calls() {
    let source = "use types as t\nlet object = t.SimpleNamespace(answer: 42)\nobject.answer";
    let program = u_syntax::parse("test.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    assert_eq!(
        interpreter
            .run(&program, "test.u", source)
            .unwrap()
            .to_string(),
        "42"
    );
}

#[test]
fn python_support_module_exposes_python_only_helpers() {
    let source = "use python\nlet types = python.import_module(\"types\")\nlet object = types.SimpleNamespace(answer: 42)\npython.get(object, \"answer\")";
    let program = u_syntax::parse("test.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    assert_eq!(
        interpreter
            .run(&program, "test.u", source)
            .unwrap()
            .to_string(),
        "42"
    );
}

#[test]
fn python_support_module_indexes_python_values() {
    let source = "use python\npython.item([10, 20, 30], 1)";
    let program = u_syntax::parse("test.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    assert_eq!(
        interpreter
            .run(&program, "test.u", source)
            .unwrap()
            .to_string(),
        "20"
    );
}

#[test]
fn python_errors_preserve_the_exception_class() {
    let source = "use builtins\nbuiltins.int(\"not-an-int\", base: 1)";
    let program = u_syntax::parse("test.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    let error = interpreter.run(&program, "test.u", source).unwrap_err();
    assert!(error.message.contains("Python ValueError"));
}

#[test]
fn u_functions_can_be_used_as_python_callbacks() {
    let source = r#"
use python
let builtins = python.import_module("builtins")
fn double(value: int) -> int: value * 2
python.list(builtins.map(double, [1, 2, 3]))
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    assert_eq!(
        interpreter
            .run(&program, "test.u", source)
            .unwrap()
            .to_string(),
        "[2, 4, 6]"
    );
}

#[test]
fn python_awaitables_can_run_from_a_u_script() {
    let source = r#"
use python
let asyncio = python.import_module("asyncio")
python.run_async(asyncio.sleep(0.0))
"#;
    let program = u_syntax::parse("test.u", source).unwrap();
    let mut interpreter = u_runtime::Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_module);
    assert_eq!(
        interpreter
            .run(&program, "test.u", source)
            .unwrap()
            .to_string(),
        "()"
    );
}
