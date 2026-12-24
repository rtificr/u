# U audit evidence

> **Historical baseline.** This document describes the workspace before the repairs. Source line numbers and observations refer to that snapshot. See the [implementation record](implementation-status.md) for the current behavior, migration notes and verification results.

These are observations from the 19 December 2026 workspace snapshot. Some cases are working controls, some record open design choices, and several expose the same defect. Use the [audit and repair plan](language-audit.md) for recommended behavior and [findings](language-findings.md) for causes. The tables record current behavior only.

## Reproducing the checks

Build with `cargo build --workspace --locked` and repeat with `--release`. Use the corresponding absolute path to `target/debug/ulang` or `target/release/ulang` from a fresh temporary directory outside any U project. If Cargo has a custom target directory, use that path instead. Use separate processes so one failed case cannot affect the next.

For example, with the desired binary on PATH, try this pair in a disposable directory.

```sh
printf '%s\n' 'let n = 1; let r = &n; *r' > main.u
ulang check main.u
ulang run main.u
printf '%s\n' 'let n = 1; let r = &n; print(*r)' > main.u
ulang check main.u
ulang run main.u
```

For S through Y, save one row as `main.u` with a final newline. Replace each spaced ↵ with a newline. `ulang check main.u` ran first. A result starting with “check” means execution was skipped. Otherwise checking passed and the result refers to `ulang run main.u`. OK means a zero exit without stdout. Values show stdout, with ↵ between lines. CLI runs do not echo the last expression. Errors are abbreviated to the first diagnostic, omitting paths, quoting and tracebacks. The CLI returned 1 on ordinary errors and 101 on Rust panics. The audit used subprocess timeouts of 0.8 seconds for checking and 2 seconds for running these small files.

| Stage | Debug | Release |
|---|---:|---:|
| Check returned a diagnostic | 31 | 31 |
| Check panicked | 4 | 4 |
| Check timed out | 1 | 1 |
| Check passed, run returned a diagnostic | 70 | 70 |
| Check passed, run panicked | 8 | 6 |
| Check passed, run exited successfully | 100 | 102 |
| Total cases | 214 | 214 |

S08 and S13 account for the two extra successes in release. Both wrap silently. The counts reflect deliberately chosen edge cases and cannot estimate a failure rate in ordinary programs. M and J are separate multi-file fixtures tested in both profiles. Python and system library outcomes depend on the host.

[Failures](#process-failures-and-boundary-controls) · [Bytecode](#bytecode-selection) · [Grammar](#grammar-and-literals) · [Types](#static-checking-and-control-flow) · [Objects](#objects-and-decorators) · [Enums](#enums-and-match) · [Collections](#collections-and-iteration) · [C](#native-functions) · [Python](#python-values-and-callbacks) · [Modules](#modules-and-interfaces) · [Projects](#project-commands) · [Operators](#operator-matrix) · [Embedding](#embedding-the-interpreter) · [Editor](#language-server-requests)

### Export the 214 individual inputs

This optional Python 3 snippet reads the Markdown tables from the workspace root and writes a new temporary directory containing the exact S–Y programs. It does not execute them. The S03 fixture intentionally hangs current builds, so keep each invocation in a process with a timeout.

```python
from pathlib import Path
from tempfile import mkdtemp
import re

guide = Path("docs/language-audit-evidence.md").read_text(encoding="utf-8")
root = Path(mkdtemp(prefix="u-cases-"))
rows = re.findall(r"^\| ([SBPTOECFY][0-9]{2}) \| `(.*?)` \| ", guide, re.M)
assert len(rows) == 214
for case, source in rows:
    folder = root / case
    folder.mkdir()
    source = source.replace(r"\|", "|").replace(" ↵ ", "\n")
    (folder / "main.u").write_bytes((source + "\n").encode())
(root / "S03/api.ui").write_bytes(b"module api\nclass Box { let value: int")
print(root)
```

## Process failures and boundary controls

For S03 only, create a sibling `api.ui` with `module api ↵ class Box { let value: int` and **no final newline**. The space on each side of ↵ is for display. Use a timeout. Panic locations refer to the corresponding crate’s `src/lib.rs` or the runtime’s `src/bytecode.rs`.

| Case | U source | Observed outcome |
|---|---|---|
| S01 | `9223372036854775808` | `check panic at syntax:247` |
| S02 | `-9223372036854775808` | `check panic at syntax:247` |
| S03 | `use api` | `check timeout` |
| S04 | `class Box { let add = 0 }; let b: Box = Box(); b + b` | `check panic at types:736` |
| S05 | `class Box { fn add() -> int: 0 }; let b: Box = Box(); b + b` | `check panic at types:739` |
| S06 | `print(1 / 0)` | `panic at runtime:1829` |
| S07 | `1 % 0` | `panic at runtime/bytecode:187` |
| S08 | `print(9223372036854775807 + 1)` | Debug `panic at runtime:1826` and release `-9223372036854775808` |
| S09 | `let a = [1]; a.remove(1)` | `panic at runtime:1691` |
| S10 | `let a = [1]; a.insert(2, 0)` | `panic at runtime:1686` |
| S11 | `let a = [1]; a.insert(1, 0); print(a)` | `[1, 0]` |
| S12 | `print((-9223372036854775807 - 1) / -1)` | `panic at runtime:1829` |
| S13 | `let x = 9223372036854775807; x++; print(x)` | Debug `panic at runtime:1368` and release `-9223372036854775808` |

## Bytecode selection

| Case | U source | Observed outcome |
|---|---|---|
| B01 | `false && (1 / 0 == 0)` | `panic at runtime/bytecode:186` |
| B02 | `print(false && (1 / 0 == 0))` | `false` |
| B03 | `let n = 1; let r = &n; *r` | `error – invalid operand for unary operator` |
| B04 | `let n = 1; let r = &n; print(*r)` | `1` |
| B05 | `@missing let n = 1` | `OK` |
| B06 | `@missing let n = 1; print(n)` | `error – unknown variable missing` |
| B07 | `@lang("unknown") let n = 1` | `OK` |
| B08 | `@lang("unknown") let n = 1; print(n)` | `error – undeclared @lang intrinsic unknown` |

## Grammar and literals

| Case | U source | Observed outcome |
|---|---|---|
| P01 | `let x = 1 2; print(x)` | `1` |
| P02 | `let x = 1e3; print(x)` | `error – unknown variable e3` |
| P03 | `print("a\qb")` | `aqb` |
| P04 | `let n = if true: 7 ↵ -2 ↵ print(n)` | `5` |
| P05 | `let n = if true: 7; -2; print(n)` | `5` |
| P06 | `let 42 = true` | `check error – expected identifier` |
| P07 | `let a = [1, ↵ 2]` | `check error – expected an expression` |
| P08 | `pub pub let p = 1; print(p)` | `1` |
| P09 | `let x: Option<int>=Some(3)` | `check error – expected > after type arguments` |
| P10 | `print(1.0e999)` | `inf` |
| P11 | `class Box<42> {}; print(Box())` | `<Box>` |
| P12 | `fn twice(x: int, x: int) -> int: x; print(twice(1,2))` | `check error – argument x was supplied more than once` |
| P13 | `print(1,)` | `check error – expected an expression` |
| P14 | `print(0 + 2 * 3 == 6 && !false)` | `true` |
| P15 | `let x = 1; let p = &x; *p++; print(x)` | `error – updates require a number` |
| P16 | `let x = 1; let p = &x; (*p)++; print(x)` | `2` |
| P17 | `let a = [1]; let x = if true: a ↵ [0] ↵ print(x)` | `1` |
| P18 | `let x = 1; if true { print(x) } ↵ (print(7))` | `1 ↵ 7 then error – value is not callable` |
| P19 | `fn f() -> int { return 2 ↵ 3 }; print(f())` | `2` |

## Static checking and control flow

| Case | U source | Observed outcome |
|---|---|---|
| T01 | `print(missing)` | `error – unknown variable missing` |
| T02 | `const a = 1; a = 2` | `error – cannot reassign constant` |
| T03 | `let x = 2; x()` | `error – value is not callable` |
| T04 | `let a = [1]; a.typo()` | `error – unknown array method` |
| T05 | `let f: any = print; f(1 + "bad")` | `error – invalid operands for operator` |
| T06 | `let a = [1]; print(a["0"])` | `error – array indexes must be non-negative integers` |
| T07 | `let d = {1.0: 2}` | `error – dictionary keys must be int, bool, or str` |
| T08 | `let d = {"a": 1}; d[2] = 8; print(d)` | `{"a": 1, 2: 8}` |
| T09 | `let x: int = if true: "bad" else: 1; print(x)` | `bad` |
| T10 | `fn f(v: bool) -> int { if v { return 1 }; "bad" }; print(f(false))` | `bad` |
| T11 | `return 4; print(5)` | `OK` |
| T12 | `fn f(): 1; print(f())` | `check error – expected type (), found type int` |
| T13 | `fn f() -> int { let n = if true { return 1 } else: 2; 3 }; print(f())` | `error – return used outside a function` |
| T14 | `fn f() -> int { match Some(2) { Some(x) { return 1 } None { return 0 } } }; print(f())` | `check error – expected type int, found type ()` |
| T15 | `let f: fn() -> int = \|\| { return 5 }; print(f())` | `check error – expected type fn() -> int, found type fn() -> ()` |
| T16 | `let i = 1; let w: () = while i > 0 { i-- }; print(w)` | `1` |
| T17 | `let n: float = 3; print(n / 2)` | `1` |
| T18 | `print(1.0 + 1)` | `error – invalid operands for operator` |
| T19 | `print(1 + 1.0)` | `check error – expected type int, found type float` |
| T20 | `let x: any = 1; print(-x)` | `check error – expected a number, found any` |
| T21 | `let n = 1; let x: int = &n; print(x)` | `<reference>` |
| T22 | `let n = 1; print(*n)` | `error – cannot dereference a non-reference` |
| T23 | `let r = &1; print(r)` | `error – expression is not a writable place` |
| T24 | `let x: int = 0; let x = "s"; print(x)` | `s` |
| T25 | `let a = [1,"s",true]; let b: bool = a[0]; print(b)` | `1` |
| T26 | `let a: [int] = [1,"bad"]; print(a)` | `[1, bad]` |
| T27 | `let a = []; a.push(1); a.push("two"); print(a)` | `[1, two]` |
| T28 | `let v: Unknown = missing` | `error – unknown variable missing` |
| T29 | `let v: T = "h"; let x: int = v; print(x)` | `h` |
| T30 | `fn pick<T>() -> T: 1; let s: str = pick(); print(s)` | `1` |
| T31 | `fn id<Item>(x: Item) -> Item: x; print(id(3))` | `check error – expected type Item, found type int` |
| T32 | `class X {}; fn f(x: X) -> X: x; print(f(X()))` | `check error – generic parameter X must be declared with <X>` |
| T33 | `let x: ((int,int),int) = ((1,2),3)` | `check error – expected type ((int, int), int), found type ((int, int), int)` |
| T34 | `let f: fn((int,int)) -> int = \|x: (int,int)\| 1` | `check error – expected type fn((int, int)) -> int, found type fn((int, int)) -> int` |
| T35 | `fn useInt(x: int) -> int: x; let f: fn(float) -> int = useInt; print(f(1.5))` | `1.5` |
| T36 | `fn foo(n: int) -> int: n; let f: fn(int) -> int = foo; print(f(arg0: 3))` | `error – unknown named argument arg0` |
| T37 | `print(value: 1)` | `error – named arguments are not supported by this foreign function` |
| T38 | `fn sub(a: int, b: int) -> int: a-b; print(sub(a: 8, 2))` | `error – argument a was supplied more than once` |
| T39 | `print([1] + [2])` | `error – invalid operands for operator` |
| T40 | `print("abc"[1])` | `error – indexing requires an array or dictionary` |
| T41 | `print((1,2)[0])` | `error – indexing requires an array or dictionary` |
| T42 | `for i in 3 { print(i) }` | `error – value is not iterable` |
| T43 | `fn f() -> int { let g = \|\| { return "str" }; 1 }; print(f())` | `check error – expected type int, found type str` |
| T44 | `fn f() -> int { if false { class Hidden {} }; class Derived: Hidden {}; 2 }; print(f())` | `error – unknown superclass` |
| T45 | `let a: Array<int> = [1,2]` | `check error – expected type Array<int>, found type [int]` |
| T46 | `let a: Dict<str,int> = {"x":2}` | `check error – expected type Dict<str, int>, found type dict<str, int>` |
| T47 | `let a = {"x": 2}; let it: Iterator<(str,int)> = a.iter()` | `check error – expected type Iterator<(str, int)>, found type Iterator<(K, V)>` |
| T48 | `fn f(v: Option<int>) -> int { match v { Some(x): x None: 1 } }; print(f(Some(2)))` | `2` |
| T49 | `let a = 1; fn get() -> int: a; let a = "late"; print(get())` | `late` |
| T50 | `fn accept(v: any) -> int: v; print(accept("bad"))` | `bad` |
| T51 | `print(1.0 == 1)` | `false` |
| T52 | `print(1 == 1.0)` | `check error – expected type int, found type float` |
| T53 | `let d: dict<str,int> = {"a":1}; let x: int = d[true]; print(x)` | `error – missing dictionary key` |
| T54 | `let x: str = match Some(4) { Some(n): n None: "" }; print(x)` | `4` |
| T55 | `let n: int = if false: 1; print(n)` | `()` |
| T56 | `let f: any = print; f(missing: 1, missing: 2)` | `error – duplicate named argument missing` |
| T57 | `fn f(value: Missing) -> Missing: value` | `OK` |
| T58 | `fn f() -> Option<int,str>: None` | `check error – expected type Option<int, str>, found type Option<T>` |
| T59 | `let x: any = 2; let y: bool = x; print(y)` | `2` |
| T60 | `fn f(x: bool) -> int { while x { return 42 } }; print(f(false))` | `()` |
| T61 | `let a = [1]; let r = &a[0]; a.insert(0,2); *r = 42; print(a)` | `[42, 1]` |
| T62 | `fn get<T>(x: T) -> T: 1; let s: str = get("hello"); print(s)` | `1` |
| T63 | `fn f(value: Option<int,str>) -> Option<int,str>: value` | `OK` |
| T64 | `let val: (any,int) = ("x",1)` | `check error – expected type (any, int), found type (str, int)` |

## Objects and decorators

| Case | U source | Observed outcome |
|---|---|---|
| O01 | `class Empty {}; let n: int = Empty(); print(n)` | `<Empty>` |
| O02 | `class Empty {}; Empty(42)` | `error – class has no init method` |
| O03 | `class Box { let x: int = "bad" }; let b: Box = Box(); print(b.x)` | `bad` |
| O04 | `class Box { let x = 1; fn set() { self.x = "bad" } }; let b = Box(); b.set(); print(b.x)` | `bad` |
| O05 | `let base = 3; class Box { let x = base }; print(Box().x)` | `error – unknown variable base` |
| O06 | `class Box { let x = Some(3) }; print(Box().x)` | `error – unknown variable Some` |
| O07 | `class Base {}; class Child: Base {}; let c: Child = Child(); let a: Base = c` | `check error – expected type Base, found type Child` |
| O08 | `class Base { fn f(x: int) -> int: x }; class Child: Base { fn f() -> str: "x" }; print(Child().f())` | `x` |
| O09 | `interface Reader { fn read(n: int) -> int }; class File {}; impl Reader for File { fn read() -> str: "bad" }; print(File().read())` | `bad` |
| O10 | `class Meter {}; impl Neg for Meter { fn neg() -> int: 42 }; print(-Meter())` | `check error – expected a number, found any` |
| O11 | `class Meter {}; impl Or for Meter { fn or(other: Meter) -> int: 42 }; let m: Meter = Meter(); print(m \|\| m)` | `true` |
| O12 | `class Meter { fn add(other: Meter) -> int: 2 }; let m: Meter = Meter(); print(m+m)` | `2` |
| O13 | `class Meter {}; impl Eq for Meter { fn eq(other: Meter) -> int: 42 }; let m: Meter = Meter(); print(m==m)` | `42` |
| O14 | `class Meter {}; impl Add for Meter { fn add(other: Meter) -> int: 1 }; impl Add for Meter { fn add(other: Meter) -> int: 2 }; print(Meter()+Meter())` | `2` |
| O15 | `class Meter {}; impl fn(a: int) -> int for Meter { a }; let m = Meter(); let y: str = m("h"); print(y)` | `h` |
| O16 | `fn replace(v: any) -> str: "hello"; @replace let n: int = 1; print(n)` | `hello` |
| O17 | `fn replace(v: any) -> int: 2; fn factory() -> any: replace; @factory() let n = 1; print(n)` | `error – too many arguments` |
| O18 | `@missing enum Color { Red }; print(Red)` | `Red` |
| O19 | `class Box { @missing fn f() -> int: 1 }; print(Box().f())` | `1` |
| O20 | `@lang("print") fn custom(x: str) -> int: 1; let n: int = custom("oops"); print(n)` | `oops ↵ ()` |
| O21 | `class Box { let x = [1] }; let b = Box(); b.x[0] = 7; print(b.x)` | `[1]` |
| O22 | `class Box { let x = [1] }; let b = Box(); b.x.push(7); print(b.x)` | `[1, 7]` |
| O23 | `class Counter { let i = 0; fn bump() -> int: self.i++ }; let c = Counter(); let a = [[1],[2]]; a[c.bump()].push(9); print((c.i,a))` | `(2, [[1], [2, 9]])` |
| O24 | `class Box { let n = 1 }; let b = Box(); let c = b; c.n = 2; print(b.n)` | `2` |
| O25 | `class Box { let n = 1 }; let b = Box(); b.n = "bad"; print(b.n)` | `bad` |
| O26 | `class Meter { fn add(other: Meter) -> int: 1 }; let m: Meter = Meter(); print(m+1)` | `check error – expected type Meter, found type int` |
| O27 | `class Box<T> { let x: T = 1 }; let b: Box<str> = Box(); let v: str = b.x; print(v)` | `1` |
| O28 | `fn get() -> int: future; let future = "oops"; print(get())` | `oops` |
| O29 | `class Box { fn init(x: int) { print(x) } }; Box("str")` | `str` |
| O30 | `class Meter {}; impl Neg for Meter { fn neg() -> int: 42 }; let m: Meter = Meter(); print(-m)` | `check error – expected a number, found Meter` |
| O31 | `class Meter {}; impl Not for Meter { fn not() -> bool: false }; let m: Meter = Meter(); print(!m)` | `check error – expected type bool, found type Meter` |
| O32 | `class Box { fn f() -> int: 2 }; print(Box.f())` | `error – method unavailable on this value` |
| O33 | `class Box { fn f(self: int) -> int: self }; print(Box().f(3))` | `3` |
| O34 | `class Thing { fn run() { pub let v = 9 } }; let t = Thing(); t.run()` | `OK` |
| O35 | `let n = 0; fn replace(v: any) -> any { n++; v }; @replace let k = 1; print(n)` | `1` |

## Enums and match

| Case | U source | Observed outcome |
|---|---|---|
| E01 | `let v: Option<int> = None; match v { Some(x): x }` | `error – non-exhaustive match` |
| E02 | `let r: Result<int,str> = Err("oops"); match r { Ok(v): v }` | `error – non-exhaustive match` |
| E03 | `enum Color { Red Blue }; match Red { Blue: 0 }` | `check error – non-exhaustive match on Color; missing Red` |
| E04 | `enum Color { Red Blue }; print(match Red { Red: 0 Red: 1 Blue: 2 Green: 3 })` | `0` |
| E05 | `enum Shape { Point(int) }; match Point(1) { Point: 2 }` | `error – pattern has wrong number of bindings` |
| E06 | `let v: str = match Some(4) { Some(x): x None: "none" }; print(v)` | `4` |
| E07 | `match 2 { Some(x): x }` | `error – match requires an enum value` |
| E08 | `enum Error { Bad { code: int } }; print(Bad(1))` | `error – field variants require every named field` |
| E09 | `print(Some(value0: 1))` | `error – named arguments are not supported by this foreign function` |
| E10 | `enum Status { Ready fn ok(s: Status) -> bool: true }; print(Ready.ok())` | `check error – expected 1 arguments, found 0` |
| E11 | `enum Flag: int { "oops": Off }` | `error – enum discriminator does not match its declared type` |
| E12 | `enum Flag: int { 1: Off 1: On }; print((Off.discriminator,On.discriminator))` | `(1, 1)` |
| E13 | `enum First { Same }; let old = Same; enum Second { Same }; print(match old { Same: 1 })` | `1` |
| E14 | `print((None == None, Some(1)==Some(1), [1]==[1], (1,2)==(1,2)))` | `(false, false, false, false)` |
| E15 | `let x: str = None.discriminator; print(x)` | `error – enum has no discriminator` |
| E16 | `enum State { On Off }; print(State.On)` | `error – unknown enum function` |
| E17 | `let v = range(1,3).next(); print(v); print(v.isSome())` | `Some(1) then error – method unavailable on this value` |
| E18 | `let v = range(1,1).next(); print(isNone(v))` | `error – method unavailable on this value` |
| E19 | `let v = Some(4).map(\|i: int\| i+1); print(v)` | `Some(5)` |
| E20 | `enum Color { Red Red }; print(Red)` | `Red` |
| E21 | `enum First { Same }; fn first(x: First) -> bool: match x { Same: true }; enum Second { Same }; let x: any = Same; print(first(x))` | `true` |
| E22 | `enum Sample { Value(int) }; let v: str = match Value(42) { Value(_): _ }; print(v)` | `42` |
| E23 | `print(match None { Some(v): v None: 0 })` | `0` |
| E24 | `enum Flag: str { "a": On }; let i: int = On.discriminator; print(i)` | `a` |
| E25 | `enum Flag { On fn test() -> int: 3 }; print(On.test())` | `error – too many arguments` |
| E26 | `enum Pair { Make(int,int) }; print(match Make(1,2) { Make(x,x): x })` | `2` |
| E27 | `enum Pair { Make { x: int, y: int } }; print(match Make(y: 2,x: 1) { Make(a,b): a+b })` | `3` |
| E28 | `let v: Option<int> = Some("bad")` | `check error – expected type Option<int>, found type Option<str>` |
| E29 | `let x: Option<str> = Some(1).map(\|v: int\| v)` | `check error – expected type Option<str>, found type Option<int>` |

## Collections and iteration

| Case | U source | Observed outcome |
|---|---|---|
| C01 | `let a: [int] = []; let x: int = a.pop(); print(x)` | `()` |
| C02 | `let d = {"ok": 1}; let x: int = d.get("missing"); print(x)` | `()` |
| C03 | `let d = {"ok": 1}; let x: int = d.remove("missing"); print(x)` | `()` |
| C04 | `print([1,2].len())` | `error – expression is not a writable place` |
| C05 | `fn make() -> [int]: [1]; print(make().pop())` | `error – expression is not a writable place` |
| C06 | `let a = [1]; a.push(value: 2)` | `error – named arguments are not supported by this foreign function` |
| C07 | `assert(true,"msg")` | `check error – expected 1 arguments, found 2` |
| C08 | `let a = [Some(3)]; print(a.contains(Some(3)))` | `false` |
| C09 | `class Count {}; impl Iterator for Count { fn next() -> Option<int>: None }; for x in Count() { print(x) }` | `error – value is not iterable` |
| C10 | `class Count {}; impl Iterable for Count { fn iter() -> Iterator<int>: range(0,3) }; for x in Count() { print(x) }` | `error – value is not iterable` |
| C11 | `let it = range(1,4); fn first(it: Iterator<int>) -> int { for n in it { return n }; 0 }; print(first(it)); print(it.next())` | `1 ↵ None` |
| C12 | `let d = {"a":1}; for entry in d { print(entry[0]) }` | `error – indexing requires an array or dictionary` |
| C13 | `let a = [1,2]; let r = &a[0]; a.remove(0); print(*r)` | `2` |
| C14 | `const a = [1]; a.push(2); print(a)` | `[1, 2]` |
| C15 | `let a = [1]; let r = &a; print(r[0])` | `error – indexing requires an array or dictionary` |
| C16 | `let n = 1; print(n.add(2))` | `error – method unavailable on this value` |
| C17 | `let n = 1; let r = &n; r++; print(n)` | `error – updates require a number` |
| C18 | `let a = [1]; let b = a; b.push(2); let r = &a; r.push(3); print((a,b))` | `([1, 3], [1, 2])` |
| C19 | `let a = [1]; let b = a.push; a = [2]; b(3); print(a)` | `[2, 3]` |
| C20 | `let d = {"key":1}; let r = &d["key"]; d.remove("key"); print(*r)` | `error – missing dictionary key` |
| C21 | `let d = {"ok": ()}; print((d.get("ok"),d.get("no")))` | `((), ())` |
| C22 | `let d = {"a": 2}; let it = d.iter(); print(it.next())` | `Some((a, 2))` |
| C23 | `let x = [1]; let a = x.pop(); let y: int = x.pop(); print(y + 2)` | `error – invalid operands for operator` |

## Native functions

F07 is specific to this macOS host. It only loads the symbol. F04–F06 use the documented double-precision cosine signature.

| Case | U source | Observed outcome |
|---|---|---|
| F01 | `extern c "m" { fn nope(s: str) -> int }` | `error – C FFI supports only int and float, not str` |
| F02 | `extern c "m" { fn nope(x: int, y: float) -> float }` | `error – mixed C numeric parameter types are not supported yet` |
| F03 | `extern c "m" { fn nope(a: int,b: int,c: int,d: int,e: int) -> int }` | `error – C FFI supports at most four arguments` |
| F04 | `extern c "m" { fn cosine(x: float) -> float as "cos" }; print(cosine(0))` | `error – expected float C argument, found 0` |
| F05 | `extern c "m" { fn cosine(x: float) -> float as "cos" }; print(cosine(0.0))` | `1` |
| F06 | `extern c "m" { fn cosine(x: float) -> float as "cos" }; print(cosine(arg0: 0.0))` | `error – named arguments are not supported by this foreign function` |
| F07 | `extern c "ulang_missing_audit_library" { fn cosine(x: float) -> float as "cos" }; print(1)` | `1` |

## Python values and callbacks

| Case | U source | Observed outcome |
|---|---|---|
| Y01 | `use fractions; let x = fractions.Fraction(1, 3); print(x); print(x.numerator)` | `0.3333333333333333 ↵ <method>` |
| Y02 | `use builtins; print(builtins.int("9223372036854775809"))` | `9223372036854776000` |
| Y03 | `use python; print(python.repr({true: "bool", 1: "int"}))` | `{True: 'int'}` |
| Y04 | `use python; use builtins; fn scale(x: int) -> any { use math; math.sqrt(x) }; print(python.list(builtins.map(scale, [4])))` | `error – Python RuntimeError: module math not found` |
| Y05 | `use python; use builtins; class Twice {}; impl fn(n: int) -> int for Twice { n*2 }; print(python.list(builtins.map(Twice(),[2])))` | `error – cannot convert this U value to Python` |
| Y06 | `use python; print(python.next(python.iter([])))` | `error – Python StopIteration` |
| Y07 | `use math; print(math.sqrt(9))` | `3` |
| Y08 | `use python; use builtins; fn twice(x: int) -> int: x*2; print(python.list(builtins.map(twice, ["a"])))` | `error – Python RuntimeError: invalid operands for operator` |
| Y09 | `use decimal; let x = decimal.Decimal("0.1"); print(x); print(x.as_tuple())` | `0.1 then error – method unavailable on this value` |
| Y10 | `use math; print(math.sqrt(1 + "oops"))` | `error – invalid operands for operator` |
| Y11 | `use python; print(python.repr(python.tuple([])))` | `()` |
| Y12 | `use python; use builtins; fn echo(x: int) -> int: x; print(python.list(builtins.map(echo, ["str"])))` | `[str]` |
| Y13 | `use python; use builtins; let x = python.tuple([]); print((len(x),len(())))` | `error – len expects an array, dictionary, tuple, or string` |
| Y14 | `use builtins; print(builtins.dict(a: 1, a: 2))` | `error – duplicate named argument a` |
| Y15 | `use python; print(python.isinstance(1, python.type(1)))` | `true` |
| Y16 | `use python; use builtins; print(python.list(builtins.map(Some,[1,2])))` | `error – cannot convert this U value to Python` |

## Modules and interfaces

Use the shown files together in a fresh directory. The two outcomes are for `ulang check main.u` and `ulang run main.u`, in that order. Both commands were attempted even after a check error. A slash between outcomes separates commands. M17 uses a copy of [python.ui](../stdlib/python/python.ui).

| Case | main.u | Other files | Check / run |
|---|---|---|---|
| M01 | `use lib; let x: int = lib.wrong; print(x)` | `lib.u` `pub let wrong: int = "bad"` | `OK` / `bad` |
| M02 | `use lib; print(lib.x)` | `lib.u` `let x = 1` | `OK` / `error – module does not export x` |
| M03 | `let local = 42; use lib; print(lib.x)` | `lib.u` `pub let x = local` | `OK` / `42` |
| M04 | `use lib; print(lib.Kind.test(lib.On))` | `lib.u` `pub enum Kind { On fn test(v: Kind) -> int: 1 }` | `OK` / `error – module does not export Kind` |
| M05 | `use lib; print(lib.value())` | `lib.u` `pub fn value() -> int { use support; support.x }`<br>`lib/support.u` `pub let x = 1`<br>`support.u` `pub let x = 99` | `OK` / `99` |
| M06 | `use lib; print(lib.foo())` | `lib.u` `pub fn foo() -> int: missing` | `OK` / `error – unknown variable missing` |
| M07 | `print(0) ↵ use lib` | `lib.u` `pub let broken = ` | `OK` / `0 then error – expected an expression` |
| M08 | `use lib; let x = lib.a; x.push(2); print((x,lib.a))` | `lib.u` `pub let a = [1]` | `OK` / `([1, 2], [1])` |
| M09 | `use lib; lib.a[0] = 2; print(lib.a)` | `lib.u` `pub let a = [1]` | `OK` / `[2]` |
| M10 | `use lib; print(lib.secret)` | `lib.u` `fn f() { pub let secret = 123 }; f()` | `OK` / `123` |
| M11 | `use first; print(first.a)` | `first.u` `use second; pub let a = 1`<br>`second.u` `use first; pub let b = first.a` | `OK` / `error – module does not export a` |
| M12 | `use lib; print(lib.tick())` | `lib.u` `pub fn tick() -> int: 1`<br>`lib.ui` `module lib ↵ fn tick() -> str` | `OK` / `1` |
| M13 | `use lib.tick; print(tick("x"))` | `lib.u` `pub fn tick(x: int) -> int: x`<br>`lib.ui` `module lib ↵ fn tick(x: int) -> int` | `OK` / `x` |
| M14 | `use lib; print(lib.tick("x"))` | `lib.u` `pub fn tick(x: int) -> int: x`<br>`lib.ui` `module lib ↵ fn tick(x: int) -> int` | `error – expected type int, found type str` / `error – expected type int, found type str` |
| M15 | `use lib; let x: Box = lib.make(); let s: str = x.n(); print(s)` | `lib.u` `class Box { fn n() -> int: 123 }; pub fn make() -> Box: Box()`<br>`lib.ui` `module lib ↵ class Box { fn n() -> int } ↵ fn make() -> Box` | `OK` / `123` |
| M16 | `use lib; let x = lib.v; print(x)` | `lib.u` `pub let v = 1`<br>`lib.ui` `module lib ↵ class Box { let x: int } ↵ fn f(p: (int,int)) -> int` | `error – expected : after interface parameter` / `error – expected : after interface parameter` |
| M17 | `use python; print(python.repr(1))` | `python.ui` (bundled copy) | `error – expected identifier` / `error – expected identifier` |
| M18 | `mod absent` | — | `OK` / `error – module absent not found` |
| M19 | `use lib; print(lib.x)` | `lib.u` `pub let x = 1`<br>`lib.ui` `module other ↵ let x: str` | `OK` / `1` |
| M20 | `use lib; print(lib.count); lib.bump(); print(lib.count)` | `lib.u` `pub let count = 0; pub fn bump() { count++ }` | `OK` / `0 ↵ 1` |
| M21 | `use lib; let x: str = lib.tick(); print(x)` | `lib.u` `pub fn tick() -> int: 1`<br>`lib.ui` `module lib ↵ fn tick() -> str` | `OK` / `1` |
| M22 | `use lib; print(lib.msg)` | `lib.u` `pub let msg = "s"`<br>`lib.ui` `module lib ↵ let msg: int extra` | `OK` / `s` |
| M23 | `use lib; print(lib.thing)` | `lib.u` `pub let thing = 1`<br>`lib.ui` `module lib ↵ class Box { let }` | `OK` / `1` |

## Project commands

Run each sequence from a fresh `app/` directory. Start with the following `u.toml` in each package and `app/src/main.u` as shown in the table. Files end at the last character shown, with `\n` and `\r` denoting actual line endings. Each extra file is relative to the parent of `app/`. For an inline path dependency, add the dependency table to the default manifest in the indicated package. Each command starts with `ulang`. Both J04 test commands selected tests/a.u first and stopped at its failure.

~~~toml
[package]
name = "app"
version = "0.1.0"
~~~

| Case | src/main.u | Setup | Commands and results |
|---|---|---|---|
| J01 | `print(7)` | Replace `app/u.toml` `[package]\nversion = "1"` | `check` → `error – u.toml requires [package] name = "..."`<br>`check src/main.u` → `OK`<br>`run` → `error – u.toml requires [package] name = "..."`<br>`run src/main.u` → `7` |
| J02 | `use tool; print(tool.x)` | Append to `app/u.toml` `[dependencies]\nlib = { path = "../dep" }\n`<br>`dep/src/tool.u` `pub let x = 11` | `check` → `OK`<br>`run` → `11` |
| J03 | `use tool; print(tool.x)` | Append to `app/u.toml` `[dependencies]\nlib = { path = "../dep#one" }\n`<br>`dep#one/src/tool.u` `pub let x = 11` | `check` → `OK`<br>`run` → `error – Python ModuleNotFoundError: No module named 'tool'` |
| J04 | `print(7)` | `app/src/helper.u` `pub let x = 1`<br>`app/tests/a.u` `use helper; assert(helper.x == 1)`<br>`app/tests/b.u` `assert(true)` | `check` → `OK`<br>`test` → `error – Python ModuleNotFoundError: No module named 'helper'`<br>`test tests/b.u` → `error – Python ModuleNotFoundError: No module named 'helper'` |
| J05 | `print(7)` | Append to `app/u.toml` `[dependencies]\nlib = { path = "../missing" }\n` | `check` → `OK`<br>`run` → `7` |
| J06 | `print(7)` | Append to `app/u.toml` `[dependencies]\nlib = "1.0"` | `check` → `OK`<br>`run` → `7` |
| J07 | `use lib; print(lib.n)` | Append to `app/u.toml` `[dependencies]\nlib = { path = "../dep" }\n`<br>Append to `dep/u.toml` `[dependencies]\nlib = { path = "../other" }\n`<br>`dep/src/lib.u` `use leaf; pub let n = leaf.n`<br>`other/src/leaf.u` `pub let n = 2` | `check` → `OK`<br>`run` → `error – Python ModuleNotFoundError: No module named 'leaf'` |
| J08 | `print(len("a   \nb"))\n` | Default | `run` → `6`<br>`fmt --check` → `error – formatting is required; run ulang fmt`<br>`fmt` → `OK`<br>`run` → `3`<br>`fmt --check` → `OK` |
| J09 | `print(7)\n` | `app/src/info.ui` `module info   \nlet x: int  ` | `fmt --check` → `OK`<br>`fmt` → `OK`<br>`check src/info.ui` → `error – expected an expression` |
| J10 | `print(7)` | Replace `app/u.toml` `[package]\nname = "a"\nname = "b"\n` | `check` → `OK`<br>`run` → `7` |
| J11 | `print(7)` | `app/src/broken.u` `let x: int = "invalid"` | `check` → `OK`<br>`run` → `7` |
| J12 | `use lib; print(lib.val)` | Append to `app/u.toml` `[dependencies]\nlib = { path = "../dep" }\n`<br>`app/src/lib.u` `pub let val = 1`<br>`dep/src/lib.ui` `module lib\nlet val: str`<br>`dep/src/lib.u` `pub let val = "dep"` | `check` → `OK`<br>`run` → `1` |
| J13 | `use lib; let n: int = lib.val; print(n)` | Append to `app/u.toml` `[dependencies]\nlib = { path = "../dep" }\n`<br>`app/src/lib.u` `pub let val = 1`<br>`dep/src/lib.ui` `module lib\nlet val: str`<br>`dep/src/lib.u` `pub let val = "dep"` | `check` → `error – expected type int, found type str`<br>`run` → `error – expected type int, found type str` |
| J14 | `print(len("a\r\nb"))\n` | Default | `run` → `4`<br>`fmt` → `OK`<br>`run` → `3` |

## Operator matrix

For each combination below, the release CLI checked both the expression `left op right` and `print(left op right)`, then ran each form that passed. The first form is eligible for bytecode except where a call such as `Some(1)` requires fallback. The second forces interpretation. This sweep compared exit categories. It did not infer the value of a silent program.

- Left operands were `3`, `3.0`, `true`, `"x"`, `()`, `[1]`, `(1,2)`, `Some(1)`.
- Right operands were `2`, `2.0`, `false`, `"y"`, `()`, `[1]`, `(1,2)`, `Some(1)`.
- Operators were `+`, `-`, `*`, `/`, `%`, `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`.

Of the 832 combinations, both forms failed checking for 783, ran successfully for 39 and passed checking but failed at runtime for 10. The last group consists of `[1] + [1]` and `3.0 op 2` for all five arithmetic and four ordering operators. Zero divisors and equal mixed numeric values are separate probes above.

## Embedding the interpreter

These probes linked the debug Rust libraries directly and called `u_syntax::parse` followed by `Interpreter::run`, with no CLI checker. Keep one interpreter for each sequence. These results matter for library users even when the CLI hides the result or starts fresh.

| ID | Procedure | Observation |
|---|---|---|
| R01 | Run `1; let x = 2`, then `x`. Repeat with a fresh interpreter and prepend `fn dummy() {};` to the first program. | Bytecode returned `1`, then unknown variable. Interpretation returned `()`, then `2`. |
| R02 | Return `let a = [[1]]; (a, a)`. Compare the arrays inside the returned tuple using `Rc::ptr_eq`. Repeat with the dummy declaration. | Shared in bytecode, distinct under interpretation. |
| R03 | Run `assert(true, "yes")` directly and compare with C07. | The runtime returns unit. The checker rejects the extra argument. |
| R04 | From `main.u`, run `use broken; broken.x` with `broken.u` containing `pub let x = 1; missing`. After the error replace the file with `pub let x = 2` and retry. | First run reports unknown variable. Retry returns stale `1`. |
| R05 | Run `fn hello() {}; hello`, downgrade the returned `Value::Function` handle with `Rc::downgrade`, drop the handle and interpreter, then check `strong_count()`. | One strong reference remains. This establishes retention for this case, without measuring long-run memory growth. |

## Language server requests

Launch `u-lsp` over stdio with a temporary workspace root. Send framed JSON-RPC requests with `initialize`, `initialized`, `textDocument/didOpen` and versioned changes. Use `initializationOptions.pythonAutoInspect = false` unless testing inspection. Positions below are zero-based. No workspace edits were applied to user files.

For L01–L04, save `let disk = 3` in `main.u`, save `let count = 4` followed by `print(count)` in `other.u`, and open this unsaved version of `main.u`.

```u
let count = 1
fn inc(count: int) -> int: count + 1
print(inc(count))
fn user(name: str): print(name)
```

| ID | Request or setup | Observed response |
|---|---|---|
| L01 | Rename at (0,7) to `total`. Also try `return` at (0,5), then rename `print` at (2,2). | Both count renames propose four edits in main and two in other, including the shadowing parameter. Renaming print includes `u://stdlib/core/prelude.u`. |
| L02 | Definition at (1,29) and (3,27). References for the outer count without its declaration. | The parameter use goes to the outer let. The unique parameter has no definition. Five references are returned for the outer count instead of one. |
| L03 | Request incoming and outgoing calls for `inc`. Resolve its code lens and a completion item carrying `data.name = "inc"`. | The declaration counts as a recursive call both ways. Both resolve results contain the request envelope. The lens shows zero references and its command arguments are empty URI, null position and empty list. |
| L04 | Send `workspace/didChangeWatchedFiles` type 2 for main, then ask for document symbols. | Only `disk` remains in the server’s view. The editor buffer itself was not overwritten. |
| L05 | Open S01 or S04, then request symbols. Separately index the unfinished S03 interface and open a valid unrelated U file. | Each panic terminates the server with exit 101. The unrelated document with the incomplete interface timed out after one second. |
| L06 | Open `module api` followed by `fn broken(` in api.ui. Separately open a U file with two independent `let` type mismatches. | No diagnostic for the broken interface. Only one for the two U errors. |
| L07 | Open the five-line sample below. Request range formatting, semantic tokens and inlay hints for line 4, columns 0–10. Set tab size to 2. | The edit spans the full file. It changes the string to `"a\n    b"` and uses four spaces. Tokens and hints include line 0. The multiline string has no semantic token. |
| L08 | Request code actions on line 0 of `print("{")` followed by `let callback: fn(int) -> int = \|x: int\| x`. | Two preferred fixes propose an unmatched closing brace and adding `: any` after the type `int`. |
| L09 | Declare `outer(a: int,b: int)` and `inner(x: int)`. Request signature help at column 16 of `outer(inner(2), 3)`. | It offers inner with active parameter 1, beyond the sole parameter. |
| L10 | Give api.ui the lines `module api` and `fn run(p: int) -> str`. Open `use api`, `api.run(2)` and a blank line. Request completion at (2,0) and definition at (1,5). | Only `p` and `run` are proposed on the blank line. Definition correctly targets api.ui. |
| L11 | Inspect tokens for `if a < b { print(b) }` after declaring a and b. Request hints for `let cmp = 1 < 2` and inspect keyword completion. | The compared b gets token type 1 (type). The hint is int. Keyword suggestions omit for and in. |
| L12 | Enable auto inspection. Create localstub.u with `pub let x = 1`. Open `use localstub` followed by `let v = 3`, then change 3 to 4. | Two Python module-not-found warnings, one per version. Diagnostics are published twice per version. |
| L13 | Invoke `u.python.inspect` on separate local Python files in the process working directory. Each defines `def greet(): pass`. Add `print(17)` on import to the second and `greet.__doc__ = "q"*200000` to the third. | The small module succeeds. Extra stdout causes invalid JSON. The large response hits the eight-second timeout. |
| L14 | Release process per trial, one didOpen and full semantic token request for successive lines of `let valueN = N`, then shutdown and exit. Three trials per size. | Median elapsed time including startup was about 6, 9, 18 and 52 ms for 100, 500, 1,000 and 2,000 lines. These timings apply to this host and input. |

L07 uses the following exact input written in JSON notation to preserve spaces.

```json
"fn f(x: int) {\nprint(\"a   \n  b\")\n}\nlet other = 1   \n"
```

For M06 the CLI also emitted `OutOfBounds` while rendering the diagnostic. M07 pointed at main.u line 1 instead of the failing imported file. E18 showed the same out-of-bounds problem for a core helper. P06 pointed to the equals sign after the offending number.
