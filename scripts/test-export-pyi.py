"""Check export-pyi offline. --host also checks a staged or installed U wheel.

Only the self-contained API fixture may run, and only under --host. The
generated Python stubs are parsed and compiled in memory, never imported.
"""

import argparse
import ast
import importlib
import inspect
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]

API = """
# TEST_PRIVATE_COMMENT must never appear in a generated interface.
fn hiddenText() -> str: "TEST_PRIVATE_BODY"
class PrivateModel { let internal = "TEST_PRIVATE_FIELD" }
pub const TITLE = "TEST_CONSTANT_VALUE"
pub let total = 0
pub fn weighted(x: int, /, y: int = 1, *rest: int, scale: float = 2.0,
                label: str, **flags: bool) -> int: x + y
pub fn choose(key: str = "TEST_DEFAULT_VALUE", *, tag: str = hiddenText()) -> str: key
pub fn reserved(*, from: int) -> int: from
pub fn identity<Value>(item: Value) -> Value: item
pub fn project<T>(f: fn(str, T) -> [T], x: T) -> [T]: f("TEST_ACTION_BODY", x)
pub fn pairs(rows: Dict<str, [int]>) -> (Dict<str, [int]>, bool): (rows, true)
pub fn values(n: int) -> Iterator<int>: range(n)
pub fn sink(x: any) -> () {}
pub fn erased(value: PrivateModel) -> PrivateModel: value
pub let alias = weighted
pub let steps = ([weighted], {"default": choose}, identity)
pub let fixed: [fn(str) -> str] = [choose]
pub interface Scorer { fn score(x: int) -> int }
pub class Model {
    const mode = "TEST_MODEL_FIELD"
    let bias = 1
    fn init(*, bias: int = 1) { self.bias = bias }
    fn predict(count: int, /, *, scale: int = 1) -> int: count * scale + self.bias
}
impl Scorer for Model { fn score(x: int) -> int: self.bias + x }
pub class Child: Model { let ready = true }
pub class Box<T> {
    let Box = 0
    fn init(value: T) {}
    fn pick(value: T) -> T: value
    fn __add__(rhs: T) -> T: rhs
}
pub class Rows {
    let _u_typing = 1
    let typing = 2
    let SupportsIndex = 3
    let values = [2, 3, 5]
    fn __len__() -> int: len(self.values)
    fn __getitem__(at: int, /) -> int: self.values[at]
    fn __setitem__(at: int, item: int) -> int { self.values[at] = item; item }
    fn __delitem__(position: int = 0, *, shift: int = 0) -> int: self.values.remove(position + shift)
    fn __contains__(sample: int) -> bool: sample in self.values
    fn __reversed__() -> Iterator<int>: reversed(self.values)
    fn __add__(offset: int, *, scale: int = 1) -> int: sum(self.values) + offset * scale
    fn __radd__(other: int, /) -> int: self.__add__(other)
    fn read(at: int) -> int: self.values[at]
}
pub class ChildRows: Rows {}
pub class MultiDrop { fn __delitem__(*positions: int) -> int: sum(positions) }
pub class NamedDrop { fn __delitem__(*, position: int) -> int: position }
pub class MapDrop { fn __delitem__(**positions: int) -> int: len(positions) }
pub class PosDrop { fn __delitem__(ordinal: int, /, bonus: int = 0) -> int: ordinal + bonus }
pub class Key {
    fn __hash__() -> int: 17
    fn __index__() -> int: 1
    fn __repr__() -> str: "TEST_KEY"
}
pub class Similar: Key { fn __eq__(other: any) -> bool: true }
pub class Again: Similar { fn __eq__(other: any) -> bool: false }
pub class Restored: Similar { fn __hash__() -> int: 20 }
class HiddenHash { fn __hash__() -> int: 7 }
pub class Exact: HiddenHash { fn __eq__(peer: Exact) -> bool: true }
pub class Locked: Exact { fn __hash__() -> int: 42 }
pub class Relocked: Locked { fn __hash__() -> int: 43 }
pub class Changed: Locked { fn __eq__(peer: Exact) -> bool: false }
pub class ReservedEq { fn __eq__(from: int) -> bool: true }
pub class Scope {
    let closed = false
    fn __enter__() -> int: 42
    fn __exit__(kind: any, error: any, trace: any) -> bool { self.closed = true; false }
}
pub class CallField {
    let __add__ = |x: int| x + 1
    let __eq__ = |other: any| false
}
pub interface Indexed { fn __getitem__(at: int) -> int }
pub interface Arithmetic<T> {
    fn __mul__(factor: T) -> T
    fn __eq__(peer: int) -> bool
    fn __delitem__(position: int) -> int
}
pub class Twice {}
impl Arithmetic<int> for Twice {
    fn __mul__(factor: int) -> int: factor * 2
    fn __eq__(peer: int) -> bool: peer == 2
    fn __delitem__(position: int) -> int: position
}
pub fn unpack<T>(box: Box<T>, arg: T) -> T: box.pick(arg)
pub enum State: int {
    1: Ready
    2: Busy(int)
    3: Failed { message: str, code: int }
    fn label(state: State) -> str: "TEST_STATE_BODY"
    fn __getitem__(state: State, ordinal: int) -> int: ordinal
    fn __delitem__(state: State, ordinal: int) -> int: ordinal
    fn __add__(state: State, amount: int = 1) -> int: state.discriminator + amount
    fn __neg__(state: State) -> int: -state.discriminator
    fn __mul__(count: int, scale: int) -> int: count * scale
}
pub fn from(value: int) -> int: value
pub let __all__ = 100
pub let __ulang__ = 200
pub let __name__ = "TEST_DUNDER_VALUE"
pub let __private__ = 300
pub class Source { let _u_Iterable = 1 }
impl Iterable<int> for Source { fn iter() -> Iterator<int>: range(4) }
pub class SourceChild: Source {}
pub class Stream<T> {
    let data: [T] = []
    fn init(data: [T]) { self.data = data }
}
impl Iterable<T> for Stream<T> { fn* iter() -> Iterator<T> { yield from self.data } }
pub fn sumItems(items: Iterable<int>) -> int: sum(items)
pub let itemTotal = sumItems
pub fn forwardItems<T>(items: Iterable<T>) -> Iterable<T>: items
pub fn getItems() -> Iterable<int>: Source()
pub let items = getItems()
pub fn sumCursor(source: Iterator<int>) -> int: sum(source)
"""
PUBLIC = (
    "TITLE", "total", "weighted", "choose", "reserved", "identity", "project",
    "pairs", "values", "sink", "erased", "alias", "steps", "fixed", "Scorer", "Model", "Child",
    "Box", "Rows", "ChildRows", "MultiDrop", "NamedDrop", "MapDrop", "PosDrop",
    "Key", "Similar", "Again", "Restored", "Exact", "Locked", "Relocked", "Changed", "ReservedEq",
    "Scope", "CallField", "Indexed", "Arithmetic", "Twice", "unpack", "State", "Ready", "Busy", "Failed",
    "Source", "SourceChild", "Stream", "sumItems", "itemTotal", "forwardItems",
    "getItems", "items", "sumCursor",
)

FOREIGN = """
use probe as local
use torch as t
use torch.Tensor as TensorAlias
use numpy as np
use torch.nn.{Module as Layer}
pub let _u_builtins = 1
pub let _u_typing = 2
pub let _u_runtime = 3
pub let _u_host = 4
pub let _u_host_2 = 5
pub let typing = 6
pub let builtins = 7
pub let list = 8
pub fn replay(x: t.Tensor, y: TensorAlias, z: np.ndarray) -> (t.Tensor, TensorAlias, np.ndarray): (x, y, z)
pub fn applyLayer(x: Layer) -> Layer: x
pub fn inspectAlias(x: local.Kind) -> local.Kind: x
pub fn collectRows(v: [int]) -> [int]: v
assert(false, "TEST_U_MODULE_EXECUTED")
"""
COLLISIONS = ("_u_builtins", "_u_typing", "_u_runtime", "_u_host", "_u_host_2",
              "typing", "builtins", "list")


# Python would mangle __x to _Layer__x in class scope. A stub can parse
# successfully and still fail compilation due to a duplicate name.
MANGLED = """
pub class Layer {
    fn op(__x: int, _Layer__x: int) -> int: __x
    fn pick<__x, _Layer__x>(first: __x, second: _Layer__x) -> __x: first
}
pub enum Label { Data { __x: int, _u_Label_namespace__x: int } }
pub interface Offset { fn __add__(self: int, _u_receiver: int) -> int }
"""

CLIENT = """
from typing import assert_type, Hashable, Iterable, Iterator
import ulang

def repeat(label: str, n: int) -> list[int]:
    return [n]

class Position:
    def __index__(self) -> int:
        return 1

with ulang.imports({"model": "model.u"}):
    import model
    assert_type(model.__ulang__, ulang.Module)
    assert_type(model.TITLE, str)
    assert_type(model.Model(bias=2).predict(3, scale=4), int)
    scorer: model.Scorer = model.Child(bias=2)
    assert_type(scorer.score(5), int)
    assert_type(model.identity("name"), str)
    assert_type(model.project(repeat, 5), list[int])
    assert_type(model.alias(1, 2, 3, label="tag", debug=True), int)
    assert_type(model.steps[0][0](1, label="tag"), int)
    assert_type(model.steps[0][0](1, 2, 3, label="tag", debug=True), int)
    assert_type(model.steps[1]["default"](), str)
    assert_type(model.steps[1]["default"](tag="x"), str)
    assert_type(model.steps[2](item=12), int)
    assert_type(model.steps[2]("row"), str)
    assert_type(model.fixed[0]("label"), str)
    adapted = ulang.as_function(model.weighted)
    assert_type(adapted(1, 2, 3, label="tag", debug=True), int)
    selected = ulang.as_function(model.choose, inputs=("key",), bind={"tag": "v1"})
    assert_type(selected("value"), str)
    assert_type(ulang.as_function(model.choose, inputs=[])(), str)
    assert_type(model.pairs({"k": [1, 2]}), tuple[dict[str, list[int]], bool])
    assert_type(model.unpack(model.Box(2), 3), int)
    assert_type(model.Failed(message="retry", code=409).label(), str)
    assert_type(model.State.Busy(2), model.State)
    assert_type(model.values(5), Iterator[int])
    assert_type(model.sumItems(model.SourceChild()), int)
    assert_type(model.itemTotal(model.getItems()), int)
    assert_type(model.sumItems(model.Stream([1, 2])), int)
    assert_type(model.sumCursor(iter([1, 2])), int)
    assert_type(model.items.iter(), Iterator[int])
    assert_type(iter(model.getItems()), Iterator[int])
    assert_type(model.forwardItems(model.Stream(["abc"])).iter(), Iterator[str])
    wide: Iterable[float] = model.getItems()
    nested = model.forwardItems(model.Stream([[1, 2]])).iter()
    assert_type(nested, Iterator[list[int]])
    rows = model.ChildRows()
    index = Position()
    reader = rows.__getitem__
    assert_type(rows[index], int)
    rows[index] = 7
    assert_type(reader(key=index), int)
    rows.__setitem__(replacement=11, key=index)
    shape: model.Indexed = rows
    assert_type(shape[index], int)
    calc: model.Arithmetic[int] = model.Twice()
    assert_type(calc * 3, int)
    assert_type(calc.__mul__(factor=4), int)
    assert_type(calc.__eq__(peer=2), bool)
    assert_type(calc.__delitem__(position=index), int)
    del calc[index]
    assert_type(model.Ready[index], int)
    assert_type(model.Ready.__getitem__(key=index), int)
    assert_type(rows.__delitem__(position=index), int)
    del rows[index]
    assert_type(model.MultiDrop().__delitem__(index, 1, index), int)
    assert_type(model.PosDrop().__delitem__(index, bonus=2), int)
    assert_type(model.NamedDrop().__delitem__(position=2), int)
    assert_type(model.MapDrop().__delitem__(second=3), int)
    assert_type(rows.__contains__(sample=2), bool)
    assert_type(reversed(rows), Iterator[int])
    assert_type(rows.__add__(offset=3, scale=4), int)
    assert_type(rows + 7, int)
    assert_type(7 + rows, int)
    assert_type(model.Box(2).__add__(rhs=9), int)
    assert_type(model.Ready.__delitem__(ordinal=index), int)
    assert_type(model.Ready.__add__(amount=2), int)
    assert_type(-model.Ready, int)
    assert_type(model.Ready + 7, int)
    del model.Ready[model.Key()]
    assert_type(rows[model.Key()], int)
    assert_type(model.Exact().__eq__(peer=model.Exact()), bool)
    assert_type(model.Similar().__hash__, None)
    hashable: Hashable = model.Restored()
    hashable = model.Relocked()
    guard = model.Scope()
    with guard as value:
        assert_type(value, int)
    assert_type(guard.__exit__(kind=None, error=None, trace=None), bool)
"""
INVALID = (
    ('model.Model(bias="bad")', "arg-type"),
    ("model.Model().predict(count=3)", "call-arg"),
    ("model.weighted(1)", "call-arg"),
    ('model.weighted(1, label="tag", debug="bad")', "arg-type"),
    ("model.alias(1, label=2)", "arg-type"),
    ("model.steps[0][0](1)", "call-arg"),
    ('model.steps[0][0](1, label="row", debug=1)', "arg-type"),
    ('model.steps[1]["default"]("row", "tag")', "call-arg"),
    ('model.steps[1]["default"](tag=1)', "arg-type"),
    ('assert_type(model.steps[2]("row"), int)', "assert-type"),
    ("model.fixed[0]()", "call-arg"),
    ("adapted(1)", "call-arg"),
    ("adapted(1, label=42)", "arg-type"),
    ('ulang.as_function(model.choose, inputs="key")', "call-overload"),
    ('ulang.as_function(model.choose, bind={"tag": "fixed"})', "call-overload"),
    ('assert_type(model.identity("name"), int)', "assert-type"),
    ("model.State.Busy(arg0=1)", "call-arg"),
    ('model.TITLE = "change"', "misc"),
    ("model.Model().mode = 'other'", "misc"),
    ("rows[1.5]", "arg-type"),
    ("rows[index] = index", "arg-type"),
    ("reader(at=index)", "call-arg"),
    ("rows.__setitem__(key=index, item=1)", "call-arg"),
    ("rows.read(index)", "arg-type"),
    ("model.sumItems([1, 2])", "arg-type"),
    ("model.sumItems(range(3))", "arg-type"),
    ("model.itemTotal(iter([1]))", "arg-type"),
    ("model.sumItems(model.Stream(['bad']))", "list-item"),
    ("model.sumCursor(model.Source())", "arg-type"),
    ("model.getItems().iter(123)", "call-arg"),
    ("changed: Iterator[list[float]] = nested", "assignment"),
    ("calc.__mul__(rhs=1)", "call-arg"),
    ("calc.__mul__(factor='a')", "arg-type"),
    ("calc.__eq__(value=2)", "call-arg"),
    ("calc.__eq__(peer='bad')", "arg-type"),
    ("calc.__delitem__(key=index)", "call-arg"),
    ("calc.__delitem__(position='bad')", "arg-type"),
    ("rows.typing = index", "assignment"),
    ("model.Ready['label']", "arg-type"),
    ("del rows['missing']", "arg-type"),
    ("rows.__delitem__(key=index)", "call-arg"),
    ("model.MultiDrop().__delitem__(index, 'bad')", "arg-type"),
    ("model.NamedDrop().__delitem__(position=index)", "arg-type"),
    ("model.MapDrop().__delitem__(position=index)", "arg-type"),
    ("model.PosDrop().__delitem__(ordinal=index)", "call-arg"),
    ("model.PosDrop().__delitem__(index, index)", "arg-type"),
    ("rows.__delitem__(position=index, shift=index)", "arg-type"),
    ("rows.__contains__(key=3)", "call-arg"),
    ("rows.__add__(3, 2)", "call-arg"),
    ("rows + 'bad'", "arg-type"),
    ("model.Box(2).__add__(rhs='x')", "arg-type"),
    ("model.Ready.__delitem__(key=index)", "call-arg"),
    ("model.Ready.__add__(offset=2)", "call-arg"),
    ("model.Ready * 3", "operator"),
    ("model.CallField() + 3", "operator"),
    ("hashable = model.Similar()", "assignment"),
    ("hashable = model.Again()", "assignment"),
    ("hashable = model.Exact()", "assignment"),
    ("hashable = model.Changed()", "assignment"),
    ("model.Exact().__eq__(peer=7)", "arg-type"),
)

TICKETS = """
from typing import assert_type
import numpy as np
import torch
import ulang

with ulang.imports({"tickets": "tickets.u", "model": "model.u"}):
    import model
    import tickets
    samples = model.Rows()
    assert_type(samples[np.int64(0)], int)
    assert_type(samples[torch.tensor(1)], int)
    samples[np.uint32(2)] = 7
    del samples[np.int64(0)]
    assert_type(samples.__delitem__(position=torch.tensor(1)), int)
    batch = tickets.collate([("mic audio", 0), ("screen", 1)])
    assert_type(batch, tuple[torch.Tensor, torch.Tensor, torch.Tensor])
    assert_type(tickets.tags, list[str])
    ids, mask = tickets.encode(["audio mic", "screen"])
    scores = torch.zeros((2, 2, 3))
    assert_type(tickets.pool(scores, mask), torch.Tensor)
    assert_type(tickets.__ulang__, ulang.Module)
"""
INVALID_TICKETS = (
    ("tickets.encode([123])", "list-item"),
    ('tickets.collate([("screen", "bad")])', "list-item"),
    ("tickets.pool(42, mask)", "arg-type"),
    ("assert_type(tickets.tags, list[int])", "assert-type"),
)


def require(condition, reason):
    if not condition:
        raise AssertionError(reason)


def equal(actual, expected, label):
    require(actual == expected, f"{label}: expected {expected!r}, got {actual!r}")


def export(binary, path, *extra, success=True):
    result = subprocess.run(
        [binary, "export-pyi", path, *extra], cwd=path.parent, timeout=30,
        capture_output=True, env={**os.environ, "PYTHONPATH": str(path.parent),
                                  "PYTHONDONTWRITEBYTECODE": "1"},
    )
    if success:
        require(result.returncode == 0, result.stderr.decode(errors="replace"))
    else:
        require(result.returncode != 0 and result.stderr, f"expected rejection of {result.args}")
    return result.stdout


def ellipsis(expr):
    return isinstance(expr, ast.Constant) and expr.value is Ellipsis


class Stub:
    def __init__(self, binary, source, text):
        source.write_text(text, encoding="utf-8")
        output = source.with_suffix(".pyi")
        raw = export(binary, source)
        equal(export(binary, source), raw, "repeat export")
        export(binary, source, "-o", output)
        equal(output.read_bytes(), raw, "file and stdout")
        equal(source.read_text(encoding="utf-8"), text, "source after export")
        self.text = raw.decode("utf-8")
        require(str(source.parent) not in self.text, "local path exposed in a stub")
        require("TEST_" not in self.text and "hiddenText" not in self.text,
                "the stub exposed a body, comment, initializer or default")
        tree = ast.parse(self.text, filename=str(output))
        compile(tree, str(output), "exec", dont_inherit=True)
        self.aliases = {}
        self.nodes = {}
        self.index(tree.body)
        self.exports = tuple(ast.literal_eval(self.nodes["__all__"].value))
        self.expect("__ulang__", "ulang.Module")
        for node in ast.walk(tree):
            if isinstance(node, (ast.stmt, ast.expr)):
                require(isinstance(node, (
                    ast.Import, ast.ImportFrom, ast.AnnAssign, ast.Assign, ast.FunctionDef,
                    ast.ClassDef, ast.Expr, ast.Name, ast.Attribute, ast.Constant,
                    ast.List, ast.Tuple, ast.Subscript, ast.BinOp,
                )), f"unexpected executable syntax: {ast.dump(node)}")
            if isinstance(node, ast.Expr):
                require(ellipsis(node.value), "unexpected expression in generated declarations")
            if isinstance(node, ast.FunctionDef):
                require(len(node.body) == 1 and isinstance(node.body[0], ast.Expr),
                        f"nonempty function body for {node.name}")
                defaults = node.args.defaults + node.args.kw_defaults
                require(all(d is None or ellipsis(d) for d in defaults),
                        f"materialized default for {node.name}")

    def index(self, body, owner=""):
        for node in body:
            if isinstance(node, ast.Import):
                for item in node.names:
                    local = item.asname or item.name
                    require(local not in self.aliases, f"duplicate helper name {local}")
                    self.aliases[local] = item.name
                continue
            if isinstance(node, (ast.ClassDef, ast.FunctionDef)):
                name = node.name
            elif isinstance(node, ast.AnnAssign):
                name = node.target.id
                require(node.value is None or ellipsis(node.value), f"initializer for {name}")
            elif isinstance(node, ast.Assign):
                name = node.targets[0].id
                if name != "__all__":
                    require(isinstance(node.value, (ast.Name, ast.Attribute)), f"non-alias {name}")
            else:
                continue
            key = owner + name
            require(key not in self.nodes and key not in self.aliases, f"name collision: {key}")
            self.nodes[key] = node
            if isinstance(node, ast.ClassDef):
                self.index(node.body, key + ".")

    def render(self, node):
        """Compare canonical names independently of the allocated helper aliases."""
        return re.sub(r"\b(\w+)(?=\.)", lambda m: self.aliases.get(m[1], m[1]), ast.unparse(node))

    def namespace(self, owner):
        """A metaclass can expose factories on the enum without adding them to values."""
        for entry in self.nodes[owner].keywords:
            if entry.arg == "metaclass":
                return entry.value.id
        return owner

    def expect(self, name, annotation):
        equal(self.render(self.nodes[name].annotation), annotation, name)

    def target(self, name):
        node = self.nodes[name]
        if isinstance(node, ast.Assign):
            value = node.value
            if isinstance(value, ast.Attribute) and isinstance(value.value, ast.Subscript):
                # A specialized interface references a private unbound method.
                alias = f"{ast.unparse(value.value.value)}.{value.attr}"
            else:
                alias = ast.unparse(value)
            local = name.rpartition(".")[0] + "." + alias
            node = self.nodes[local if local in self.nodes else alias]
        return node

    def function(self, name, args, result):
        node = self.target(name)
        expected = ast.parse(f"def example({args}): ...").body[0]
        equal(self.render(node.args), ast.unparse(expected.args), name)
        equal(self.render(node.returns), result, f"{name} result")


def check_api(stub):
    equal(stub.exports, PUBLIC, "__all__ in source order")
    require(set(PUBLIC) <= stub.nodes.keys(), "missing public declaration")
    require(stub.nodes.keys().isdisjoint({"from", "__private__", "__name__", "PrivateModel"}),
            "reserved or private name exposed")
    require(any(line.lstrip().startswith("#") and re.search(r"\bfrom\b", line)
                for line in stub.text.splitlines()), "missing explanation for the omitted keyword")
    stub.expect("TITLE", "typing.Final[builtins.str]")
    stub.expect("total", "builtins.int")
    stub.function("weighted", "x: builtins.int, /, y: builtins.int = ..., *rest: builtins.int, "
                  "scale: builtins.float = ..., label: builtins.str, **flags: builtins.bool",
                  "builtins.int")
    stub.function("choose", "key: builtins.str = ..., *, tag: builtins.str = ...", "builtins.str")
    stub.function("reserved", "*args: typing.Any, **kwargs: typing.Any", "builtins.int")
    stub.function("identity", "item: Value", "Value")
    stub.function("project", "f: typing.Callable[[builtins.str, T], builtins.list[T]], x: T",
                  "builtins.list[T]")
    rows = "builtins.dict[builtins.str, builtins.list[builtins.int]]"
    stub.function("pairs", f"rows: {rows}", f"builtins.tuple[{rows}, builtins.bool]")
    stub.function("values", "n: builtins.int", "typing.Iterator[builtins.int]")
    # The Source field reserves the preferred private name. All references
    # must use the same collision-free protocol, including inferred values.
    iterable = "_u_Iterable_2"
    stub.function(f"{iterable}.iter", "self", "typing.Iterator[Item]")
    stub.function(f"{iterable}.__iter__", "self", "typing.Iterator[Item]")
    stub.function("sumItems", f"items: {iterable}[builtins.int]", "builtins.int")
    stub.function("forwardItems", f"items: {iterable}[T]", f"{iterable}[T]")
    stub.function("getItems", "", f"{iterable}[builtins.int]")
    stub.expect("items", f"{iterable}[builtins.int]")
    stub.function("sumCursor", "source: typing.Iterator[builtins.int]", "builtins.int")
    stub.function("sink", "x: typing.Any", "None")
    stub.function("erased", "value: typing.Any", "typing.Any")
    equal(stub.render(stub.nodes["alias"].value), "weighted", "function alias")
    stub.expect("fixed", "builtins.list[typing.Callable[[builtins.str], builtins.str]]")
    steps = stub.nodes["steps"].annotation.slice.elts
    callbacks = (steps[0].slice, steps[1].slice.elts[1], steps[2])
    for callback, original in zip(callbacks, ("weighted", "choose", "identity"), strict=True):
        protocol = stub.nodes[callback.id]
        equal(stub.render(protocol.bases[0]), "typing.Protocol", original)
        signature = stub.target(callback.id + ".__call__")
        expected = stub.target(original)
        equal(list(parameters(signature.args))[1:], list(parameters(expected.args)), original)
        equal(stub.render(signature.returns), stub.render(expected.returns), original)
    for name, param in (("identity", "Value"), ("project", "T"), ("Box", "T"), ("unpack", "T")):
        equal([p.name for p in stub.nodes[name].type_params], [param], name)
    stub.function("unpack", "box: Box[T], arg: T", "T")
    stub.expect("Model.bias", "builtins.int")
    equal(stub.render(stub.nodes["Model.mode"].returns), "builtins.str", "read-only field")
    for key, base in (("Child", "Model"), ("Scorer", "typing.Protocol")):
        require(base in map(stub.render, stub.nodes[key].bases), f"{key} missing base {base}")
    stub.function("Model.__init__", "self, *, bias: builtins.int = ...", "None")
    stub.function("Model.predict", "self, count: builtins.int, /, *, scale: builtins.int = ...",
                  "builtins.int")
    for method in ("Scorer.score", "Model.score"):
        stub.function(method, "self, x: builtins.int", "builtins.int")
    stub.function("Box.pick", "self, value: T", "T")
    for owner in ("Rows", "State"):
        stub.function(f"{owner}._ulang_getitem", "self, key: typing.SupportsIndex", "builtins.int")
        equal(stub.render(stub.nodes[f"{owner}.__getitem__"].value), "_ulang_getitem",
              "getitem alias")
    stub.function("Rows._ulang_setitem", "self, key: typing.SupportsIndex, replacement: builtins.int",
                  "None")
    stub.function("Rows.read", "self, at: builtins.int", "builtins.int")
    stub.function("Rows.__delitem__",
                  "self: Rows, position: typing.SupportsIndex = ..., *, shift: builtins.int = ...",
                  "builtins.int")
    stub.function("MultiDrop.__delitem__", "self: MultiDrop, *positions: typing.SupportsIndex",
                  "builtins.int")
    stub.function("NamedDrop.__delitem__", "self: NamedDrop, *, position: builtins.int",
                  "builtins.int")
    stub.function("MapDrop.__delitem__", "self: MapDrop, **positions: builtins.int", "builtins.int")
    stub.function("PosDrop.__delitem__",
                  "self: PosDrop, ordinal: typing.SupportsIndex, /, bonus: builtins.int = ...",
                  "builtins.int")
    stub.function("Rows.__contains__", "self: Rows, sample: builtins.int", "builtins.bool")
    stub.function("Rows.__add__", "self: Rows, offset: builtins.int, *, scale: builtins.int = ...",
                  "builtins.int")
    stub.function("Rows.__radd__", "self, other: builtins.int, /", "builtins.int")
    stub.function("Box.__add__", "self: Box[T], rhs: T", "T")
    stub.function("Arithmetic.__mul__", "self: typing.Any, factor: T", "T")
    stub.function("Arithmetic.__eq__", "self: typing.Any, peer: builtins.int", "builtins.bool")
    stub.function("Arithmetic.__delitem__", "self: typing.Any, position: typing.SupportsIndex",
                  "builtins.int")
    stub.function("State.__delitem__", "state: State, ordinal: typing.SupportsIndex", "builtins.int")
    stub.function("State.__add__", "state: State, amount: builtins.int = ...", "builtins.int")
    stub.function("State.__neg__", "state: State", "builtins.int")
    stub.function("Key.__repr__", "self", "builtins.str")
    stub.function("Key.__hash__", "self", "builtins.int")
    stub.function("Restored.__hash__", "self", "builtins.int")
    stub.expect("Similar.__hash__", "typing.ClassVar[None]")
    stub.expect("Exact.__hash__", "typing.ClassVar[None]")
    stub.expect("Changed.__hash__", "typing.ClassVar[None]")
    for hidden in ("State.__mul__", "CallField.__add__", "CallField.__eq__",
                   "CallField.__hash__", "ChildRows.__add__", "Again.__hash__"):
        require(hidden not in stub.nodes, f"unexpected descriptor {hidden}")
    stub.expect("Rows.typing", "builtins.int")
    stub.function("State.discriminator", "self", "builtins.int")
    stub.function("State.label", "state: State", "builtins.str")
    stub.expect("Ready", "typing.Final[State]")
    namespace = stub.namespace("State")
    stub.function(f"{namespace}.Ready", "self", "State")
    for prefix in ("", namespace + "."):
        stub.function(prefix + "Busy", "arg0: builtins.int, /", "State")
        stub.function(prefix + "Failed", "*, message: builtins.str, code: builtins.int", "State")


def check_foreign(stub):
    equal(stub.exports, COLLISIONS + ("replay", "applyLayer", "inspectAlias", "collectRows"),
          "foreign exports")
    require(stub.aliases.keys().isdisjoint(COLLISIONS), "helper shadows an export")
    for name in COLLISIONS:
        stub.expect(name, "builtins.int")
    stub.function("replay", "x: torch.Tensor, y: torch.Tensor, z: numpy.ndarray",
                  "builtins.tuple[torch.Tensor, torch.Tensor, numpy.ndarray]")
    stub.function("applyLayer", "x: torch.nn.Module", "torch.nn.Module")
    stub.function("inspectAlias", "x: probe.Kind", "probe.Kind")
    stub.function("collectRows", "v: builtins.list[builtins.int]", "builtins.list[builtins.int]")


def parameters(args):
    """Reconstruct Python parameter order, kind and default presence without exec."""
    p = inspect.Parameter
    count = len(args.posonlyargs) + len(args.args) - len(args.defaults)
    for i, arg in enumerate(args.posonlyargs + args.args):
        kind = p.POSITIONAL_ONLY if i < len(args.posonlyargs) else p.POSITIONAL_OR_KEYWORD
        yield arg.arg, kind, i >= count
    if args.vararg:
        yield args.vararg.arg, p.VAR_POSITIONAL, False
    for arg, default in zip(args.kwonlyargs, args.kw_defaults, strict=True):
        yield arg.arg, p.KEYWORD_ONLY, default is not None
    if args.kwarg:
        yield args.kwarg.arg, p.VAR_KEYWORD, False


def check_host(path, stub):
    import ulang

    def compare(name, value, *, bound=False):
        node = stub.target(name)
        shape = list(parameters(node.args))[int(bound):]
        signature = inspect.signature(value)
        live = signature.parameters.values()
        require(all(p.default is inspect.Parameter.empty or p.default is Ellipsis for p in live),
                f"host exposed a materialized default for {name}")
        equal(shape, [(p.name, p.kind, p.default is Ellipsis) for p in live], name)

        # The host uses actual Python primitives and strings for U-specific
        # annotations. Compare the directly representable objects here.
        for parameter in ast.walk(node.args):
            if isinstance(parameter, ast.arg) and parameter.arg in signature.parameters:
                hint = signature.parameters[parameter.arg].annotation
                if hint in (int, float, bool, str):
                    expected = f"builtins.{hint.__name__}"
                    if (name.endswith(".__delitem__") and hint is int
                            and parameter.arg == next(iter(signature.parameters))
                            and signature.parameters[parameter.arg].kind not in
                            (inspect.Parameter.KEYWORD_ONLY, inspect.Parameter.VAR_KEYWORD)):
                        expected = "typing.SupportsIndex"
                    equal(stub.render(parameter.annotation), expected, f"{name}.{parameter.arg}")
        result = signature.return_annotation
        if result in (int, float, bool, str, None):
            expected = "None" if result is None else f"builtins.{result.__name__}"
            equal(stub.render(node.returns), expected, f"{name} return annotation")

    name = "_ulang_pyi_fixture_" + uuid4().hex
    with ulang.imports({name: path}):
        module = importlib.import_module(name)
        require(path.samefile(module.__file__), "expected the fresh fixture")
        owner = module.__ulang__
        try:
            require(isinstance(owner, ulang.Module), "missing U owner")
            equal(module.__all__, stub.exports, "runtime exports")
            require("from" in owner.exports() and "__private__" in owner.exports(),
                    "the omitted declarations were missing from the fixture")
            for key in stub.exports:
                value = getattr(module, key)
                if isinstance(stub.nodes[key], ast.FunctionDef):
                    compare(key, value)
            require(module.alias is module.weighted, "host alias identity")
            compare("alias", module.alias)
            weighted, choices, identity = module.steps
            require(weighted[0] is module.weighted, "nested callback identity")
            compare("weighted", weighted[0])
            compare("choose", choices["default"])
            compare("identity", identity)
            equal(weighted[0](2, label="row"), 3, "nested callback defaults")
            equal(choices["default"](tag="row"), "TEST_DEFAULT_VALUE", "keyword callback")
            equal(identity(item=42), 42, "generic callback")
            equal(module.fixed[0]("row"), "row", "explicit callback")
            compare("Source.iter", module.SourceChild().iter, bound=True)
            equal(module.sumItems(module.SourceChild()), 6, "inherited U iterable")
            equal(module.itemTotal(module.items), 6, "iterable alias")
            equal(list(module.getItems()), list(range(4)), "iterable result")
            equal(list(module.forwardItems(module.Stream([2, 3])).iter()), [2, 3], "generic iter")
            equal(module.sumCursor(iter([3, 5])), 8, "Python iterator")
            for value in ([1, 2], range(2), iter([1, 2])):
                try:
                    module.sumItems(value)
                except ulang.RuntimeError as error:
                    require("expected Iterable<int>" in str(error), f"incorrect rejection {error}")
                else:
                    raise AssertionError(f"accepted {type(value)} as a U iterable")
            compare("Model.__init__", module.Model, bound=True)
            compare("Model.__init__", module.Child, bound=True)
            compare("Box.__init__", module.Box, bound=True)
            instance = module.Child()
            compare("Model.predict", instance.predict, bound=True)
            compare("Model.score", instance.score, bound=True)
            compare("Box.pick", module.Box(1).pick, bound=True)
            rows = module.ChildRows()
            compare("Rows._ulang_getitem", rows.__getitem__, bound=True)
            compare("Rows._ulang_setitem", rows.__setitem__, bound=True)
            compare("State._ulang_getitem", module.Ready.__getitem__, bound=True)

            class Position:
                def __index__(self):
                    return 1

            index = Position()
            equal(rows.__setitem__(key=index, replacement=7), None, "discarded setter return")
            equal(rows.__getitem__(key=index), 7, "direct getitem")
            equal(module.Ready.__getitem__(key=index), 1, "enum getitem")
            for label, method in (
                ("Rows.__add__", rows.__add__),
                ("Rows.__radd__", rows.__radd__),
                ("Rows.__contains__", rows.__contains__),
                ("Rows.__delitem__", rows.__delitem__),
                ("MultiDrop.__delitem__", module.MultiDrop().__delitem__),
                ("PosDrop.__delitem__", module.PosDrop().__delitem__),
                ("MapDrop.__delitem__", module.MapDrop().__delitem__),
                ("NamedDrop.__delitem__", module.NamedDrop().__delitem__),
                ("Box.__add__", module.Box(2).__add__),
                ("Twice.__mul__", module.Twice().__mul__),
                ("Twice.__eq__", module.Twice().__eq__),
                ("Twice.__delitem__", module.Twice().__delitem__),
                ("State.__delitem__", module.Ready.__delitem__),
                ("State.__add__", module.Ready.__add__),
                ("State.__neg__", module.Ready.__neg__),
            ):
                compare(label, method, bound=True)
            equal(rows.__add__(offset=2, scale=4), 22, "descriptor kwargs")
            equal(2 + rows, 16, "reverse operator")
            equal(module.Twice().__mul__(factor=4), 8, "interface keyword")
            equal(module.Twice() * 4, 8, "interface operator")
            equal(module.Twice().__delitem__(position=index), 1, "interface index")
            equal(rows.__delitem__(position=index), 7, "declared deletion result")
            del rows[module.Key()]
            equal(rows.values, [2], "indexable deletion")
            equal(module.Ready.__delitem__(ordinal=index), 1, "enum deletion")
            equal(module.MultiDrop().__delitem__(index, 1, index), 3, "variadic deletion keys")
            equal(module.PosDrop().__delitem__(index, bonus=3), 4, "positional deletion key")
            equal(module.NamedDrop().__delitem__(position=8), 8, "keyword-only deletion key")
            equal(module.MapDrop().__delitem__(second=3), 1, "mapping deletion key")
            equal(module.Ready + 3, 4, "enum addition")
            equal(-module.Ready, -1, "unary enum slot")
            equal(hash(module.Restored()), 20, "hash restoration")
            equal(hash(module.Relocked()), 43, "hash override after restoration")
            for instance in (module.Similar(), module.Again(), module.Exact(), module.Changed()):
                require(type(instance).__hash__ is None, "equality without a hash")
            guard = module.Scope()
            compare("Scope.__exit__", guard.__exit__, bound=True)
            with guard as value:
                equal(value, 42, "context entry")
            require(guard.closed, "missing context exit")
            compare("State.label", module.State.label)
            compare("State.label", module.Ready.label, bound=True)
            for variant in ("Busy", "Failed"):
                compare(f"{stub.namespace('State')}.{variant}", getattr(module.State, variant))
        finally:
            owner.close()
    require(name not in sys.modules, "scoped import survived context exit")


def check_clients(mypy, root, name, valid, invalid, *, scientific=False):
    """Check both clients in one pass. Never execute either Python file."""
    good = root / f"use_{name}.py"
    bad = root / f"bad_{name}.py"
    good.write_text(valid, encoding="utf-8")
    # Append invalid uses inside the same imports scope so names, shapes
    # and types match the positive example on every line.
    lines = valid.splitlines()
    expected = []
    for call, code in invalid:
        lines.append(f"    {call}")
        expected.append((bad.name, len(lines), code))
    bad.write_text("\n".join(lines) + "\n", encoding="utf-8")
    command = [mypy, "--strict", "--python-version", "3.13", "--cache-dir", os.devnull,
               "--no-pretty", "--no-color-output", "--show-error-codes"]
    if scientific:
        command.extend(["--python-executable", sys.executable])
    result = subprocess.run(
        [*command, good.name, bad.name, f"{name}.pyi"], cwd=root, timeout=180,
        env={**os.environ, "MYPYPATH": str(ROOT / "python")}, capture_output=True, text=True,
    )
    errors = []
    for line in result.stdout.splitlines():
        if ": error: " in line:
            match = re.fullmatch(r"(.+?):(\d+)(?::\d+)?: error: .* \[([\w-]+)\]", line)
            require(match, f"unrecognized mypy diagnostic: {line}")
            errors.append((match[1], int(match[2]), match[3]))
    require(result.returncode == 1 and sorted(errors) == sorted(expected),
            f"expected errors only at {expected}\n{result.stdout}{result.stderr}")
    print(f"{name}: strict mypy accepted the client and rejected {len(expected)} invalid uses")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, default=ROOT / "target/debug/ulang")
    parser.add_argument("--host", action="store_true", help="also compare against an installed U wheel")
    parser.add_argument("--mypy", type=Path, metavar="PATH", help="also type-check Python clients")
    parser.add_argument("--scientific", action="store_true",
                        help="with --mypy, check tickets.u against this Python's torch types")
    args = parser.parse_args()
    if args.scientific and args.mypy is None:
        parser.error("--scientific requires --mypy PATH")
    binary = args.ulang.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="U pyi λ ") as directory:
        root = Path(directory)
        api_path = root / "model.u"
        api = Stub(binary, api_path, API)
        check_api(api)
        if args.host:
            check_host(api_path, api)

        empty = Stub(binary, root / "private.u", 'let secret = "TEST_PRIVATE_VALUE"\n')
        equal(empty.exports, (), "private module exports")

        mangled = Stub(binary, root / "mangled.u", MANGLED)
        fallback = "*args: typing.Any, **kwargs: typing.Any"
        mangled.function("Layer.op", f"self, {fallback}", "builtins.int")
        mangled.function("Layer.pick", "self, first: typing.Any, second: _Layer__x", "typing.Any")
        mangled.function(f"{mangled.namespace('Label')}.Data", fallback, "Label")

        if args.mypy:
            mypy = args.mypy.resolve(strict=True)
            check_clients(mypy, root, "model", CLIENT, INVALID)
            if args.scientific:
                source = ROOT / "examples/python-host/tickets.u"
                Stub(binary, root / "tickets.u", source.read_text(encoding="utf-8"))
                check_clients(mypy, root, "tickets", TICKETS, INVALID_TICKETS, scientific=True)

        # The foreign module is exclusively for export. Even a successful
        # import attempt that swallowed the exception would leave evidence.
        (root / "probe.py").write_text(
            "from pathlib import Path\nPath(__file__).with_suffix('.ran').touch()\n"
            "raise RuntimeError('probe should never be imported')\n", encoding="utf-8",
        )
        check_foreign(Stub(binary, root / "tensor.u", FOREIGN))
        require(not (root / "probe.ran").exists(), "export executed an imported Python module")
        existing = root / "keep.pyi"
        existing.write_bytes(b"unchanged\n")
        export(binary, api_path, "-o", existing, success=False)
        equal(existing.read_bytes(), b"unchanged\n", "existing stub")
        wrong_suffix = root / "model.py"
        export(binary, api_path, "-o", wrong_suffix, success=False)
        require(not wrong_suffix.exists(), "wrote a Python module instead of a stub")
        broken = root / "invalid.u"
        broken.write_text('pub let number: int = "wrong"\n', encoding="utf-8")
        output = root / "invalid.pyi"
        export(binary, broken, "-o", output, success=False)
        require(not output.exists(), "a failed analysis wrote a stub")
    suffix = " and installed-host signatures" if args.host else ""
    print(f"Passed export-pyi validation on Python {sys.version.split()[0]}{suffix}")


if __name__ == "__main__":
    main()
