//! Exercise graph-to-runtime contracts through actual Python and C imports.
mod common;
use common::cli;
use std::fs;

#[test]
fn c_arguments_are_exact_for_direct_dynamic_and_expanded_values() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let declaration = r#"extern c "m" { fn sqrt(x:float)->float }"#;
    for (call, valid) in [
        ("sqrt(f)", true),
        ("sqrt(...fs)", true),
        ("sqrt(i)", false),
        ("sqrt(...ints)", false),
        ("alias(i)", false),
        ("alias(...ints)", false),
        ("alias(...fs)", true),
    ] {
        let text = format!(
            "{declaration}\nlet alias:fn(float)->float=sqrt\nlet f:any=4.0\nlet fs:any=[4.0]\nlet i:any=4\nlet ints:any=[4]\nprint({call})"
        );
        fs::write(dir.join("main.u"), text).unwrap();
        let run = cli(dir, &["run", "main.u"]);
        assert_eq!(run.ok, valid, "{call} {} {}", run.out, run.err);
        if valid {
            assert_eq!(run.out, "2\n");
        } else {
            assert!(run.err.contains("expected float C argument"), "{}", run.err);
        }
    }
}

#[cfg(feature = "python")]
fn host() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("spread_host.ui"),
        r#"module spread_host
fn route(x:float, /, count:int=..., *rest:float, title:str, **weights:float) -> float
fn options() -> any
fn sequence() -> any
fn invoke(callback:fn(float)->float, /) -> float
fn echo<T>(first:T, *rest:T) -> T
fn fixed(x:float, /, count:int=..., *, title:str) -> float
class Box {
    fn init(n:float, /, *, scale:float=...)
    fn add(*xs:float, **ys:float) -> float
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("spread_host.py"),
        r#"from pathlib import Path

def entered():
    Path("entered").touch()

def route(x, /, count=0, *rest, title, **weights):
    assert type(x) is float and type(count) is int
    assert all(type(v) is float for v in (*rest, *weights.values()))
    assert title == "ok"
    return x + count + sum(rest) + sum(weights.values())

def sequence():
    return iter((1, 2))

def options():
    return dict(title="ok", x=5)

def invoke(callback):
    entered()
    return callback(3)

def echo(first, *rest):
    entered()
    assert all(type(v) is type(first) for v in rest)
    return first

def fixed(*args, **kwargs):
    # Deliberately more permissive than the interface. Bad calls must
    # fail before entering this implementation.
    entered()
    return 0.0

class Box:
    def __init__(self, n, /, *, scale=1.0):
        assert type(n) is float and type(scale) is float
        self.value = n * scale

    def add(self, *xs, **ys):
        assert all(type(v) is float for v in (*xs, *ys.values()))
        return self.value + sum(xs) + sum(ys.values())
"#,
    )
    .unwrap();
    temp
}

#[cfg(feature = "python")]
#[test]
fn typed_python_spreads_bind_each_emitted_value_in_source_order() {
    let temp = host();
    let dir = temp.path();
    fs::write(
        dir.join("worker.u"),
        r#"use spread_host as p
pub fn compute()->float {
    let extra:any={"title":"ok","x":5}
    p.route(...p.sequence(),3,...[4],...:extra)
}"#,
    )
    .unwrap();
    fs::write(
        dir.join("main.u"),
        r#"use spread_host as p
use worker
let order = 0
fn args()->any { order = order*10 + 1; [1,2] }
fn shifted()->int { order = order*10 + 2; 3 }
fn opts()->any { order = order*10 + 3; p.options() }
assert(p.route(...args(),shifted(),4,...:opts()) == 15.0)
assert(order == 123)
assert(worker.compute() == 15.0)
let f = p.route
assert(f(...(1,2,3), ...:{"title":"ok","x":4}) == 10.0)
assert(f(...[1], title:"ok") == 1.0)
let values:any=[2]
let settings:any={"scale":3}
let box = p.Box(...values,...:settings)
assert(box.add(...values,4,...:{"z":5}) == 17.0)
let cb:any=[|x:any| x / 2]
assert(p.invoke(...cb) == 1.5)
assert(p.echo(1.0,...values) == 1.0)
fn native(x:float, y:float=2.0)->float:x/y
let nativeArgs:any=[3]
assert(native(...nativeArgs) == 1.5)
print("ok")
"#,
    )
    .unwrap();
    let result = cli(dir, &["run", "main.u"]);
    assert!(result.ok, "{}", result.err);
    assert_eq!(result.out, "ok\n");
}

#[cfg(feature = "python")]
#[test]
fn typed_python_rejects_malformed_dynamic_expansions_before_entering_host_code() {
    let temp = host();
    let dir = temp.path();
    for (case, reason) in [
        (
            r#"let xs:any=[]; p.fixed(...xs,title:"ok")"#,
            "missing required",
        ),
        (
            r#"let xs:any=[1,2,3]; p.fixed(...xs,title:"ok")"#,
            "keyword-only",
        ),
        (
            r#"let xs:any=[1,2]; p.fixed(...xs,count:2,title:"ok")"#,
            "more than once",
        ),
        (
            r#"let xs:any=[1]; p.fixed(...xs,"wrong",title:"ok")"#,
            "expected int",
        ),
        (
            r#"let opts:any={}; p.fixed(1,...:opts)"#,
            "missing required keyword-only",
        ),
        (
            r#"let opts:any={"title":false}; p.fixed(1,...:opts)"#,
            "expected str",
        ),
        (
            r#"let opts:any={"extra":false}; p.fixed(1,...:opts)"#,
            "unknown named",
        ),
        (
            r#"let opts:any={"x":2}; p.fixed(1,...:opts)"#,
            "positional-only",
        ),
        (
            r#"let opts:any={"title":"again"}; p.fixed(1,title:"ok",...:opts)"#,
            "duplicate named",
        ),
        ("let xs:any=[false]; p.invoke(...xs)", "expected fn"),
        ("let xs:any=[1,2]; p.invoke(...xs)", "expected fn"),
        (r#"let xs:any=["bad"]; p.echo(1.0,...xs)"#, "expected float"),
    ] {
        let source = format!("use spread_host as p\n{case}");
        fs::write(dir.join("main.u"), source).unwrap();
        let check = cli(dir, &["check", "main.u"]);
        assert!(check.ok, "{case}\n{}", check.err);
        let run = cli(dir, &["run", "main.u"]);
        assert!(!run.ok && run.err.contains(reason), "{case}\n{}", run.err);
        assert!(
            !dir.join("entered").exists(),
            "unexpected host call: {case}"
        );
    }
}
