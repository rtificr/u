//! The checked source graph supplies expression types to both executors.
//! This backend is deliberately independent of CPython and native libraries.
use std::{any::Any, collections::HashMap, rc::Rc};
use u_runtime::{
    Engine, Interpreter, RuntimeError, Value,
    foreign::{CallArgs, CallbackContext, ForeignValue},
};

struct Probe(String);
impl Probe {
    fn opaque(name: &str) -> Value {
        Value::Foreign(Rc::new(Self(name.into())))
    }
}
impl ForeignValue for Probe {
    fn nominal_type(&self, path: &[&str]) -> Option<Rc<dyn u_runtime::foreign::ForeignType>> {
        let kind = if path.is_empty() {
            self.0.clone()
        } else {
            path.join(".")
        };
        Some(Rc::new(KindToken(kind)))
    }
    fn is_callable(&self) -> bool {
        !matches!(self.0.as_str(), "Vector" | "probe")
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn get_member(&self, name: &str) -> Result<Value, String> {
        match name {
            "wrong" => Ok(Value::Str("bad data".into())),
            "integer" => Ok(Value::Int(3)),
            _ => Ok(Self::opaque(name)),
        }
    }
    fn set_member(&self, name: &str, value: Value) -> Result<(), String> {
        if name == "scale" && matches!(value, Value::Float(_)) {
            Ok(())
        } else {
            Err("expected a widened property value".into())
        }
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        Err("missing callback context".into())
    }
    fn call_with_context(
        &self,
        mut args: CallArgs,
        ctx: &CallbackContext,
    ) -> Result<Value, String> {
        match self.0.as_str() {
            "aggregate" => {
                let title = args.named.shift_remove("title");
                if !matches!(title, None | Some(Value::Str(_))) {
                    return Err("expected a string title".into());
                }
                let mut total = 0.0;
                for value in args.positional.into_iter().chain(args.named.into_values()) {
                    let Value::Float(n) = value else {
                        return Err("variadic argument was not widened".into());
                    };
                    total += n;
                }
                Ok(Value::Float(total))
            }
            "half" => {
                let argument = args
                    .positional
                    .pop()
                    .or_else(|| args.named.shift_remove("x"));
                let Some(Value::Float(n)) = argument else {
                    return Err("expected a widened float".into());
                };
                Ok(Value::Float(n / 2.0))
            }
            "make" | "wrong_callable" => Ok(Self::opaque("Vector")),
            "get" => Ok(Self::opaque("half")),
            "callbacks" => Ok(Value::Array(Rc::new(std::cell::RefCell::new(vec![
                Self::opaque("Vector"),
            ])))),
            "cursor" | "bad_cursor" => Ok(Self::opaque(&self.0)),
            "get_broken" => Ok(Self::opaque("broken")),
            "run" => ctx.call_value(
                args.positional.pop().unwrap(),
                CallArgs::positional(vec![Value::Int(2)]),
            ),
            "broken" => Ok(Value::Str("not an integer".into())),
            "nothing" => Ok(Value::Unit),
            _ => Err("unknown function".into()),
        }
    }
    fn next(&self) -> Result<Option<Value>, String> {
        Ok(Some(match self.0.as_str() {
            "cursor" => Value::Int(3),
            "bad_cursor" => Value::Str("wrong".into()),
            _ => return Err("not an iterator".into()),
        }))
    }
    fn display(&self) -> String {
        format!("<{}>", self.0)
    }
}

fn checked(text: &str, engine: Engine) -> Result<Value, RuntimeError> {
    let file = "probe-script.u";
    let ui = u_syntax::parse_interface(
        "probe.ui",
        r#"
module probe
class Vector {
    const wrong: int
    const integer: float
    const rows: [int]
    let scale: float
    fn aggregate(*values: float, title: str = ..., **weights: float) -> float
}
fn aggregate(*values: float, title: str = ..., **weights: float) -> float
fn make() -> Vector
fn wrong_callable() -> fn(float) -> float
fn get() -> fn(float) -> float
fn callbacks() -> [fn(float) -> float]
fn cursor() -> Iterator<float>
fn bad_cursor() -> Iterator<float>
fn get_broken() -> fn(float) -> float
fn half(x: float) -> float
fn run(f: fn(float) -> float) -> float
fn broken() -> int
fn nothing() -> ()
"#,
    )
    .unwrap();
    let program = u_syntax::parse(file, text).unwrap_or_else(|e| panic!("{text}\n{e}"));
    let analysis = u_types::analyze(&program, file, text, &[ui], &HashMap::new());
    assert!(analysis.errors.is_empty(), "{text}\n{:?}", analysis.errors);
    let mut vm = Interpreter::default();
    vm.set_engine(engine);
    vm.set_module_interfaces(HashMap::from([(
        (file.into(), vec!["probe".into()]),
        "probe.ui".into(),
    )]));
    vm.set_expression_types(HashMap::from([(file.into(), analysis.expr_types)]));
    vm.set_argument_types(HashMap::from([(file.into(), analysis.argument_types)]));
    vm.set_call_contracts(HashMap::from([(file.into(), analysis.call_contracts)]));
    vm.set_foreign_module_loader(|module| {
        Ok(Probe::opaque(
            module.strip_prefix("probe.").unwrap_or(module),
        ))
    });
    vm.run(&program, file, text)
}

#[test]
fn a_declared_collection_property_needs_explicit_access_for_nested_writes() {
    for engine in [Engine::Auto, Engine::Interpreter] {
        let failure = checked("use probe\nprobe.make().rows[0] = 7", engine).unwrap_err();
        assert!(
            failure.message.contains("use a raw host handle"),
            "{engine:?}: {failure}"
        );
    }
}

#[test]
fn foreign_signatures_widen_labeled_and_positional_arguments_and_check_results() {
    let text = r#"
use probe as lib
let object: lib.Vector = lib.make()
object.scale = 3
fn halve(n: float) -> float: n / 2
(lib.half(3),lib.half(x:5),object.integer/2,lib.run(halve),lib.nothing())
"#;
    assert_eq!(
        checked(text, Engine::Auto).unwrap().to_string(),
        "(1.5, 2.5, 1.5, 1, ())"
    );
    for text in ["use probe\nprobe.broken()", "use probe\nprobe.make().wrong"] {
        let error = checked(text, Engine::Auto).unwrap_err();
        assert!(error.message.contains("expected int"), "{error}");
        assert_eq!(error.span.offset(), 10);
    }
    let error = checked(
        "use probe\nlet v:any=\"oops\"\nprobe.make().scale=v",
        Engine::Auto,
    )
    .unwrap_err();
    assert!(error.message.contains("expected float"), "{error}");
}

#[test]
fn inferred_float_storage_and_explicit_dynamic_slots_stay_distinct() {
    for engine in [Engine::Interpreter, Engine::Bytecode, Engine::Auto] {
        let text = r#"
let amount=1.0
amount=3
let dynamic:any=1.0
dynamic=3
let branch=1
(amount / 2, dynamic / 2, branch / 2)
"#;
        assert_eq!(checked(text, engine).unwrap().to_string(), "(1.5, 1, 0)");
    }
    let text = r#"
class Sample { let value = 1.0 }
let sample=Sample()
sample.value=3
let items=[1.0]
items.push(3)
let map={"key":1.0}
map["key"]=3
let mixed=[1.0,3]
let branch=if false:1.0 else:3
(sample.value/2,items[1]/2,map["key"]/2,mixed[1]/2,branch/2)
"#;
    assert_eq!(
        checked(text, Engine::Auto).unwrap().to_string(),
        "(1.5, 1.5, 1.5, 1, 1)"
    );
}

#[test]
fn dynamic_assignments_to_inferred_slots_are_checked_at_runtime() {
    for text in [
        "let dynamic:any=\"bad\"\nlet x=1\nx=dynamic",
        "let dynamic:any=\"bad\"\nlet a=[1]\na.push(dynamic)",
        "let dynamic:any=\"bad\"\nclass C { let x=1 }\nlet c=C()\nc.x=dynamic",
    ] {
        let error = checked(text, Engine::Auto).unwrap_err();
        assert!(error.message.contains("expected int"), "{error}");
    }
}

#[test]
fn documented_examples_remain_checked_executable_programs() {
    let guide = include_str!("../../../docs/runtime.md");
    let scripts = guide
        .split("```u\n")
        .skip(1)
        .map(|part| part.split_once("\n```").unwrap().0);
    let mut count = 0;
    for script in scripts {
        checked(script, Engine::Auto).unwrap_or_else(|error| panic!("{script}\n{error}"));
        count += 1;
    }
    assert!(count >= 6);
}

#[test]
fn dynamically_narrowed_functions_require_a_callable_host_object() {
    let error = checked(
        "use probe\nlet v:any=probe.make()\nlet f: fn() -> int = v",
        Engine::Auto,
    )
    .unwrap_err();
    assert!(error.message.contains("expected fn"), "{error}");
}

struct Reentrant(Box<dyn Fn()>);
impl ForeignValue for Reentrant {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        (self.0)();
        Ok(Value::Int(42))
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        Err("read only".into())
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        Err("not callable".into())
    }
    fn display(&self) -> String {
        (self.0)();
        "hello".into()
    }
}

#[test]
fn formatting_and_narrowing_release_borrows_before_host_callbacks() {
    use std::cell::RefCell;
    use u_runtime::{Key, Place};
    let array = Rc::new(RefCell::new(Vec::new()));
    let storage = Rc::downgrade(&array);
    let host = Rc::new(Reentrant(Box::new(move || {
        storage.upgrade().unwrap().borrow_mut().clear()
    })));
    let wrapped = Value::Array(array.clone());
    array.borrow_mut().push(Value::Foreign(host.clone()));
    assert_eq!(wrapped.to_string(), "[hello]");
    assert!(array.borrow().is_empty());
    array
        .borrow_mut()
        .push(Value::Ref(Place::Foreign(host, "value".into())));
    let mut vm = Interpreter::default();
    let text = "fn first(items: [&int]) -> int: *items[0]\nfirst";
    let function = vm
        .run(&u_syntax::parse("test.u", text).unwrap(), "test.u", text)
        .unwrap();
    let result = vm
        .call_value(function, CallArgs::positional(vec![wrapped]))
        .unwrap();
    assert!(matches!(result, Value::Int(42)));
    assert!(array.borrow().is_empty());

    let dict = Rc::new(RefCell::new(indexmap::IndexMap::new()));
    let storage = Rc::downgrade(&dict);
    let host = Rc::new(Reentrant(Box::new(move || {
        storage.upgrade().unwrap().borrow_mut().clear()
    })));
    let wrapped = Value::Dict(dict.clone());
    dict.borrow_mut()
        .insert(Key::I(7), Value::Foreign(host.clone()));
    assert_eq!(wrapped.to_string(), "{7: hello}");
    assert!(dict.borrow().is_empty());
    dict.borrow_mut()
        .insert(Key::I(7), Value::Ref(Place::Foreign(host, "value".into())));
    let text = "fn read(items: Dict<int,&int>) -> int: *items[7]\nread";
    let function = vm
        .run(&u_syntax::parse("test.u", text).unwrap(), "test.u", text)
        .unwrap();
    let result = vm
        .call_value(function, CallArgs::positional(vec![wrapped]))
        .unwrap();
    assert!(matches!(result, Value::Int(42)));
    assert!(dict.borrow().is_empty());
}

#[test]
fn functions_returned_by_foreign_calls_check_shape_arguments_and_results() {
    let value = checked("use probe\nlet halve=probe.get()\nhalve(3)", Engine::Auto).unwrap();
    assert!(matches!(value, Value::Float(1.5)));
    for (expression, expected) in [
        ("probe.wrong_callable()", "expected fn"),
        ("probe.callbacks()", "expected fn"),
        ("probe.bad_cursor().next()", "expected float"),
        ("probe.get_broken()(1)", "expected float"),
        ("let v: any = \"bad\"\nprobe.get()(v)", "expected float"),
    ] {
        let error = checked(&format!("use probe\n{expression}"), Engine::Auto).unwrap_err();
        assert!(error.message.contains(expected), "{expression}\n{error}");
    }
}

#[test]
fn variadic_arguments_follow_the_checked_parameter_mapping() {
    let source = r#"
use probe
use probe.aggregate as combine
let item = probe.make()
let x=combine(1,2,3,title:"label",a:4,b:5)
let y=item.aggregate(6,7,extra:8)
let z=probe.aggregate()
(x,y,z)
"#;
    assert_eq!(
        checked(source, Engine::Auto).unwrap().to_string(),
        "(15, 21, 0)"
    );
    for expression in ["probe.aggregate(1,2,bad)", "probe.aggregate(other:bad)"] {
        let text = format!("use probe\nlet bad:any=\"oops\"\n{expression}");
        let error = checked(&text, Engine::Auto).unwrap_err();
        assert!(
            error.message.contains("expected float"),
            "{expression}\n{error}"
        );
        let start = error.span.offset();
        assert_eq!(&text[start..start + error.span.len()], "bad");
    }
}

#[test]
fn expanded_calls_preserve_host_signatures_and_blame_the_emitting_operand() {
    let text = r#"
use probe
let inputs:any=[1,2]
let options:any={"title":"test","weight":4}
let direct=probe.aggregate(...inputs,3,...:options)
let method=probe.make().aggregate(...[1],...inputs,4,title:"test",extra:2)
let cb:any=[|n:any| n / 4]
(direct,method,probe.run(...cb),probe.half(...:{"x":3}))
"#;
    for engine in [Engine::Auto, Engine::Interpreter] {
        assert_eq!(
            checked(text, engine).unwrap().to_string(),
            "(10, 10, 0.5, 1.5)"
        );
        for (source, blame) in [
            (r#"let xs:any=[1,"bad"]; probe.aggregate(...xs)"#, "xs"),
            (
                r#"let opts:any={"x":"bad"}; probe.aggregate(...:opts)"#,
                "opts",
            ),
            (
                r#"let xs:any=[1]; let bad:any=false; probe.aggregate(...xs,bad)"#,
                "bad",
            ),
        ] {
            let text = format!("use probe\n{source}");
            let error = checked(&text, engine).unwrap_err();
            assert!(error.message.contains("expected float"), "{text}\n{error}");
            let start = error.span.offset();
            assert_eq!(&text[start..start + error.span.len()], blame);
        }
    }
}

#[test]
fn expanded_u_calls_check_required_slots_before_running_defaults_or_body() {
    for (argument, reason) in [
        ("[]", "missing argument"),
        ("[1,2,3]", "expected 2 arguments"),
        ("[false]", "expected float"),
    ] {
        let text = format!(
            "use probe\nfn run(x:float,y:int=probe.broken())->float:x\nlet args:any={argument}\nrun(...args)"
        );
        let error = checked(&text, Engine::Auto).unwrap_err();
        assert!(error.message.contains(reason), "{text}\n{error}");
    }
}

#[test]
fn declared_foreign_iterators_check_values_only_when_pulled() {
    let value = checked(
        "use probe\nlet bad=probe.bad_cursor()\nlet next=probe.cursor().next()\noptionOr(next,0.0)/2",
        Engine::Auto,
    ).unwrap();
    assert!(matches!(value, Value::Float(1.5)));
}

struct KindToken(String);

impl u_runtime::foreign::ForeignType for KindToken {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn same(&self, other: &dyn u_runtime::foreign::ForeignType) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|token| token.0 == self.0)
    }
    fn accepts(&self, value: &Value) -> Result<bool, String> {
        if self.0 == "Unavailable" {
            return Err("host type was unloaded".into());
        }
        Ok(
            matches!(value, Value::Foreign(v) if v.as_any().downcast_ref::<Probe>().is_some_and(|v| v.0 == self.0)),
        )
    }
}

#[test]
fn dynamic_class_tokens_follow_the_lexical_import_and_survive_in_contracts() {
    for engine in [Engine::Interpreter, Engine::Auto] {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_foreign_module_loader(|name| {
            Ok(Probe::opaque(name.strip_prefix("lib.").unwrap_or(name)))
        });
        let mut evaluate = |code: &str| {
            let file = "types.u";
            let program = u_syntax::parse(file, code).unwrap();
            vm.run(&program, file, code)
        };
        evaluate(
            r#"
use lib as p
use lib.Vector as V
fn wrap(x: V) -> p.Vector: x
fn read(x: &[p.Vector]) -> p.Vector: x[0]
let items: [V] = [wrap(p.make())]
"#,
        )
        .unwrap();
        assert_eq!(evaluate("read(&items)").unwrap().to_string(), "<Vector>");
        for (bad, expected) in [
            ("wrap(p.half)", "expected V"),
            ("items.push(p.half)", "expected V"),
            ("let missing:p.Unavailable=p.half", "host type was unloaded"),
        ] {
            let error = evaluate(bad).unwrap_err();
            assert!(error.message.contains(expected), "{bad}\n{error}");
        }
        assert_eq!(evaluate("len(items)").unwrap().to_string(), "1");
    }
}

#[test]
fn temporary_collection_writes_preserve_storage_and_convert_like_bound_collections() {
    checked(
        r#"
let values = [1.0]
assert(([1.0][0] = 2) / 4 == 0.5)
assert((values[:][0] = 2) / 4 == 0.5)
assert(((values + values)[0] = 2) / 4 == 0.5)
assert((collect(values)[0] = 2) / 4 == 0.5)
assert((sorted(values)[0] = 2) / 4 == 0.5)
assert(([1.0][:] = [2])[0] / 4 == 0.5)
assert(({"a": 1.0}["b"] = 2) / 4 == 0.5)
assert(({"a": [1.0]}.values()[0][0] = 2) / 4 == 0.5)
assert(values == [1.0])
let element = &[1.0][0]
*element = 2
assert(*element / 4 == 0.5)
let entry = &{"a": 1.0}["a"]
*entry = 2
assert(*entry / 4 == 0.5)

class Marker {}
let mixed = (Marker(), [1.0])
let add = mixed[1].append
add(2)
assert(mixed[1][1] / 4 == 0.5)
let dynamic: any = [1.0]
dynamic.append(2)
assert(dynamic[1] / 4 == 0)
let open: [any] = [1]
open[:].append("ok")
"#,
        Engine::Auto,
    )
    .unwrap();
}

#[test]
fn temporary_receivers_check_dynamic_keys_and_values_including_escaped_slots_and_methods() {
    for source in [
        "[1][0] = bad",
        "[1][:] = [bad]",
        "[[1]][0][0] = bad",
        r#"{"a": 1}["a"] = bad"#,
        r#"{1: 2}[bad] = 3"#,
        r#"{1: 2}[bad]"#,
        r#"{1: 2}.get(bad)"#,
        r#"bad in {1: 2}"#,
        r#"bad == bad in {1: 2}"#,
        r#"bad in {1: 2} == {1: 2}"#,
        "let slot = &[1][0]\n*slot = bad",
        "let add = [1].append\nadd(bad)",
        "let xs = [1]\nxs[:].append(bad)",
        "[1].contains(bad)",
        "[1].index(bad)",
        "let xs = [1]\nlet alias: any = &xs\nalias[0] = bad",
    ] {
        let text = format!("let bad: any = \"oops\"\n{source}");
        let error = checked(&text, Engine::Interpreter).unwrap_err();
        assert!(
            error.message.contains("expected int, found str"),
            "{text}\n{error}"
        );
    }
}

#[test]
fn float_array_search_validates_but_never_rounds_integer_needles() {
    checked(
        r#"
let exact = 9007199254740992
let next = exact + 1
let xs = [9007199254740992.0]
assert(exact in xs && xs.contains(exact) && xs.index(exact) == 0)
assert(next not in xs && !xs.contains(next))
assert(![9007199254740992.0].contains(next))
let search = xs.index
assert(try { search(next); false } except as e { e == "value not found in array" })
let dynamic: any = next
assert(!xs.contains(dynamic))
let nested: [(int, [float])] = [(0, xs)]
assert(nested.contains((0, [exact])))
assert(!nested.contains((0, [next])))
xs.append(next)
assert(xs[1] == exact)
"#,
        Engine::Auto,
    )
    .unwrap();
}

#[test]
fn metadata_lookups_follow_the_current_source_and_installed_graph() {
    use u_types::Type;
    let mut vm = Interpreter::default();
    vm.set_foreign_module_loader(|module| Ok(Probe::opaque(module)));
    let run = |vm: &mut Interpreter, file: &str, text: &str| {
        vm.run(&u_syntax::parse(file, text).unwrap(), file, text)
    };
    run(&mut vm, "setup.u", "use probe").unwrap();
    let read = "probe.integer";
    let call = "probe.half(42)";
    let value_span = 0..read.len();
    let arg_span = (call.len() - 3)..(call.len() - 1);
    let a = "first/batch.u";
    let b = "second/batch.u";
    let other = "third/batch.u";
    vm.set_expression_types(HashMap::from([
        (a.into(), vec![(value_span.clone(), Type::Float)]),
        (b.into(), vec![(value_span.clone(), Type::Int)]),
    ]));
    vm.set_argument_types(HashMap::from([
        (a.into(), vec![(arg_span.clone(), Type::Int)]),
        (b.into(), vec![(arg_span.clone(), Type::Float)]),
    ]));
    for _ in 0..2 {
        for file in [a, "first/./batch.u", a] {
            assert!(matches!(run(&mut vm, file, read), Ok(Value::Float(3.0))));
            assert!(
                run(&mut vm, file, call)
                    .unwrap_err()
                    .message
                    .contains("widened float")
            );
        }
        assert!(matches!(run(&mut vm, other, read), Ok(Value::Int(3))));
        assert!(matches!(run(&mut vm, b, read), Ok(Value::Int(3))));
        assert!(matches!(run(&mut vm, b, call), Ok(Value::Float(21.0))));
        assert!(run(&mut vm, other, call).is_err());
    }
    vm.set_expression_types(HashMap::from([(b.into(), vec![(value_span, Type::Str)])]));
    vm.set_argument_types(HashMap::from([(a.into(), vec![(arg_span, Type::Float)])]));
    assert!(
        run(&mut vm, b, read)
            .unwrap_err()
            .message
            .contains("expected str")
    );
    assert!(run(&mut vm, b, call).is_err());
    assert!(matches!(run(&mut vm, a, read), Ok(Value::Int(3))));
    assert!(matches!(run(&mut vm, a, call), Ok(Value::Float(21.0))));
}

#[test]
fn a_reentrant_graph_replacement_keeps_the_current_callee_signature_only() {
    use std::cell::RefCell;
    use u_types::Type;
    let owner = Rc::new(RefCell::new(Interpreter::default()));
    let file = "service.u";
    let text = "use probe\nfn run(input: any) -> any: probe.half(input.n)\nrun";
    let callee = text.find("probe.half").unwrap();
    let arg = text.find("input.n").unwrap();
    let (run, context) = {
        let mut vm = owner.borrow_mut();
        vm.set_foreign_module_loader(|module| Ok(Probe::opaque(module)));
        let signature = Type::Function {
            params: vec![("x".into(), Type::Float)],
            result: Box::new(Type::Float),
        };
        vm.set_expression_types(HashMap::from([(
            file.into(),
            vec![(callee..callee + "probe.half".len(), signature)],
        )]));
        let run = vm
            .run(&u_syntax::parse(file, text).unwrap(), file, text)
            .unwrap();
        (run, vm.callback_context())
    };
    // The host can install a new graph while evaluating an argument.
    // Keep the resolved callee for this call. Read any argument-specific
    // contract at the point the argument crosses the boundary.
    let invoke = |params: Vec<(std::ops::Range<usize>, Type)>| {
        let weak = Rc::downgrade(&owner);
        let value = Value::Foreign(Rc::new(Reentrant(Box::new(move || {
            let vm = weak.upgrade().unwrap();
            let mut vm = vm.borrow_mut();
            vm.set_expression_types(HashMap::new());
            vm.set_argument_types(HashMap::from([(file.into(), params.clone())]));
        }))));
        context.call_value(run.clone(), CallArgs::positional([value]))
    };
    assert!(matches!(invoke(vec![]), Ok(Value::Float(21.0))));
    assert!(invoke(vec![]).unwrap_err().contains("widened float"));
    assert!(matches!(
        invoke(vec![(arg..arg + "input.n".len(), Type::Float)]),
        Ok(Value::Float(21.0))
    ));
}
