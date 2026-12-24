"""Exercise Python special methods on live U instances and enum values.

Run with an installed U wheel. Pass --scientific for NumPy and CPU PyTorch.
"""

from collections.abc import Hashable, Iterable
from concurrent.futures import ThreadPoolExecutor
import gc
import inspect
import math
import operator
import os
from pathlib import Path
import sys
import tempfile
import unittest
import weakref

import ulang

SCIENTIFIC = "--scientific" in sys.argv
if SCIENTIFIC:
    sys.argv.remove("--scientific")


INDEX = """
pub class Position {
    let value: int = 0
    fn init(n: int) { self.value = n }
    fn __index__() -> int: self.value
}
"""

# These names deliberately do not come from the implementation's registry.
BINARY = (
    "add", "sub", "mul", "truediv", "floordiv", "mod", "matmul", "pow",
    "lshift", "rshift", "and", "or", "xor",
)
COMPARE = ("lt", "le", "eq", "ne", "ge", "gt")


class Protocols(unittest.TestCase):
    def test_fields_and_native_operators_do_not_advertise_python_protocols(self):
        with ulang.compile("""
pub class Fields {
    let __index__ = || 3
    let __bool__ = || false
    let __len__ = || 0
    let __str__ = || "field"
    let __iter__ = || [1]
    let __add__ = |x: int| x + 1
    let __contains__ = |x: int| true
    let __call__ = || 5
}
pub class Native {}
impl Add<int, int> for Native { fn add(other: int) -> int: other + 2 }
pub fn native(x: Native) -> int: x + 3
""") as m:
            fields = m.Fields()
            self.assertEqual(fields.__index__(), 3)  # An ordinary field is still readable.
            self.assertTrue(fields)
            self.assertFalse(callable(fields))
            self.assertNotIsInstance(fields, Iterable)
            self.assertNotEqual(str(fields), "field")
            self.assertEqual(m.native(m.Native()), 5)
            for op in (operator.index, len, iter, lambda x: 1 in x, lambda x: x + 2):
                with self.subTest(op=op), self.assertRaises(TypeError):
                    op(fields)
            with self.assertRaises(TypeError):
                m.Native() + 3

    def test_live_wrapper_keeps_the_protocols_present_at_export(self):
        with ulang.compile("""
use python
interface Numeric { fn __index__() -> int }
pub class Meter {}
pub let first = Meter()
pub let saved = python.keep(first)
pub let local = Meter()
impl Numeric for Meter { fn __index__() -> int: 4 }
""") as m:
            self.assertIs(m.first, m.saved)
            self.assertEqual(m.first.__index__(), 4)  # Ordinary lookup sees the later method.
            with self.assertRaises(TypeError):
                operator.index(m.first)
            self.assertEqual(operator.index(m.local), 4)  # First exported after the impl.

    def test_numeric_conversions_index_fallback_and_inheritance(self):
        with ulang.compile("use builtins\n" + INDEX + """
pub class Score: Position {
    fn __int__() -> int: self.value + 10
    fn __float__() -> float: self.value + 0.25
    fn __complex__() -> any: builtins.complex(self.value, 5)
    fn __floor__() -> int: 1
    fn __ceil__() -> int: 3
    fn __trunc__() -> int: 2
    fn __round__(digits: int = -1) -> int: self.value + digits
}
pub fn exact(x: int) -> int: x
""") as m:
            p = m.Position(3)
            self.assertEqual((operator.index(p), int(p), float(p), bin(p)), (3, 3, 3.0, "0b11"))
            self.assertEqual(list(range(p)), [0, 1, 2])
            self.assertEqual("abcd"[p:], "d")
            s = m.Score(2)
            self.assertIsInstance(s, m.Score)
            self.assertIsInstance(s, m.Position)
            self.assertNotIsInstance(p, m.Score)
            self.assertEqual((operator.index(s), int(s), float(s)), (2, 12, 2.25))
            self.assertEqual((round(s), round(s, 3)), (1, 5))
            self.assertEqual(complex(s), 2 + 5j)
            self.assertEqual((math.floor(s), math.ceil(s), math.trunc(s)), (1, 3, 2))
            with self.assertRaisesRegex(ulang.RuntimeError, "expected int"):
                m.exact(p)

    def test_enum_instance_and_static_methods_are_distinct(self):
        with ulang.compile("""
pub enum Axis {
    Last, Offset(int)
    fn __index__(axis: Axis) -> int {
        match axis { Last: -1; Offset(n): n }
    }
    fn __add__(axis: Axis, step: int) -> int: axis.__index__() + step
    fn __float__() -> float: 42.0
    fn __contains__(label: str) -> bool: true
}
""") as m:
            self.assertEqual(m.Axis.__float__(), 42.0)
            self.assertTrue(m.Axis.__contains__("name"))
            for axis, index in [(m.Last, -1), (m.Offset(2), 2)]:
                self.assertIsInstance(axis, m.Axis)
                self.assertEqual(operator.index(axis), index)
                self.assertEqual(axis + 3, index + 3)
                self.assertEqual(float(axis), float(index))
                with self.assertRaises(TypeError):
                    "name" in axis

    def test_text_formatting_paths_and_representation_fallback(self):
        with ulang.compile("""
use builtins
pub class Model {
    fn __repr__() -> str: "Model(β)"
    fn __str__() -> str: "β"
    fn __format__(spec: str) -> str: f"β[{spec}]"
    fn __bytes__() -> any: builtins.bytes([85, 0, 255])
    fn __fspath__() -> str: "weights/β.pt"
}
pub class Label { fn __repr__() -> str: "train" }
""") as m:
            item = m.Model()
            self.assertEqual((repr(item), str(item)), ("Model(β)", "β"))
            self.assertEqual(repr([item]), "[Model(β)]")
            self.assertEqual((f"{item}", f"{item:04}", f"{item!s}"), ("β[]", "β[04]", "β"))
            self.assertEqual(bytes(item), b"U\x00\xff")
            self.assertEqual(os.fspath(item), "weights/β.pt")
            self.assertEqual(Path(item).name, "β.pt")
            self.assertEqual(str(m.Label()), "train")
            with self.assertRaises(TypeError):
                format(m.Label(), "x")

    def test_python_rejects_invalid_special_method_results(self):
        with ulang.compile("""
pub class Bad {
    fn __index__() -> float: 1.5
    fn __int__() -> str: "1"
    fn __float__() -> int: 1
    fn __hash__() -> str: "1"
    fn __bytes__() -> str: "no"
    fn __complex__() -> int: 1
    fn __length_hint__() -> str: "1"
    fn __repr__() -> int: 1
    fn __str__() -> int: 1
    fn __format__(spec: str) -> int: 1
    fn __fspath__() -> int: 1
}
""") as m:
            bad = m.Bad()
            for op in (operator.index, int, float, complex, hash, repr, str, bytes,
                       format, os.fspath, operator.length_hint):
                with self.subTest(op=op), self.assertRaises(TypeError):
                    op(bad)

    def test_direct_calls_keep_defaults_keywords_and_the_bound_receiver(self):
        with ulang.compile("""
pub class Bias {
    let value = 3
    fn __add__(amount: int = 4, *, scale: int = 1) -> int: self.value + amount * scale
    fn __contains__(key: int) -> bool: key == self.value
}
""") as m:
            item = m.Bias()
            saved = item.__add__
            signature = inspect.signature(saved)
            self.assertEqual(list(signature.parameters), ["amount", "scale"])
            self.assertIs(signature.parameters["scale"].kind, inspect.Parameter.KEYWORD_ONLY)
            self.assertEqual(saved(), 7)
            self.assertEqual(saved(scale=2, amount=3), 9)
            self.assertTrue(item.__contains__(key=3))
            item.value = 8
            self.assertEqual(saved(2), 10)
            self.assertEqual(item + 2, 10)

    def test_binary_reflected_inplace_and_comparison_dispatch(self):
        methods = []
        names = [prefix + op for op in BINARY for prefix in ("", "r", "i")]
        for name in (*COMPARE, *names, "divmod", "rdivmod"):
            methods.append(f'fn __{name}__(x: int) -> (str, int): ("{name}", x)')
        with ulang.compile("pub class Probe {\n" + "\n".join(methods) + "\n}") as m:
            x = m.Probe()
            for name in BINARY:
                op = getattr(operator, name + "_" if name in ("and", "or") else name)
                inplace = getattr(operator, "i" + name)
                with self.subTest(name=name):
                    self.assertEqual(op(x, 7), (name, 7))
                    self.assertEqual(op(8, x), ("r" + name, 8))
                    self.assertEqual(inplace(x, 9), ("i" + name, 9))
            self.assertEqual(divmod(x, 3), ("divmod", 3))
            self.assertEqual(divmod(4, x), ("rdivmod", 4))
            for name in COMPARE:
                with self.subTest(name=name):
                    self.assertEqual(getattr(operator, name)(x, 3), (name, 3))

    def test_unary_modular_power_and_inplace_identity(self):
        with ulang.compile("""
pub class Value {
    let n = -5
    fn __neg__() -> int: -self.n
    fn __pos__() -> int: self.n
    fn __abs__() -> int: abs(self.n)
    fn __invert__() -> int: ~self.n
    fn __pow__(power: int, modulus: int) -> int: (self.n ** power) % modulus
    fn __iadd__(step: int) -> Value { self.n += step; self }
}
""") as m:
            x = alias = m.Value()
            self.assertEqual((-x, +x, abs(x), ~x), (5, -5, 5, 4))
            self.assertEqual(pow(x, 4, 7), pow(-5, 4, 7))
            x += 12
            self.assertIs(x, alias)
            self.assertEqual(alias.n, 7)

    def test_not_implemented_requests_the_other_operands_method(self):
        class Other:
            def __radd__(self, left):
                return left

            def __lt__(self, other):
                return "right wins"

        with ulang.compile("""
use builtins
pub class Left {
    fn __add__(x: any) -> any: builtins.NotImplemented
    fn __gt__(x: any) -> any: builtins.NotImplemented
    fn __iadd__(x: any) -> any: builtins.NotImplemented
}
""") as m:
            left, right = m.Left(), Other()
            self.assertIs(left.__add__(right), NotImplemented)
            self.assertIs(left + right, left)
            self.assertIs(operator.iadd(left, right), left)
            self.assertEqual(left > right, "right wins")
            with self.assertRaises(TypeError):
                left + 1

    def test_matching_protocols_in_same_named_classes_still_reflect(self):
        # A Python binary operator skips reflection for two identical types.
        source = """
use builtins
pub class Unit {
    fn __add__(other: any) -> any: builtins.NotImplemented
    fn __radd__(other: any) -> str: "MODULE"
}
"""
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name in ("east", "west"):
                (root / f"{name}.u").write_text(source.replace("MODULE", name), encoding="utf-8")
            with ulang.compile("""
use east
use west
pub let left = east.Unit()
pub let right = west.Unit()
""", filename=root / "main.u") as m:
                self.assertEqual(m.left + m.right, "west")
                self.assertEqual(m.right + m.left, "east")
                with self.assertRaises(TypeError):
                    m.left + m.left

    def test_reflection_precedes_the_base_operation_only_for_an_override(self):
        with ulang.compile("""
pub class Base {
    fn __add__(other: any) -> str: "left"
    fn __radd__(other: any) -> str: "right"
}
pub class Child: Base { fn __radd__(other: any) -> str: "child" }
pub class Inherited: Base {}
pub class Sized: Base {
    fn __len__() -> int: 4
    fn __radd__(other: any) -> str: "sized"
}
""") as m:
            base = m.Base()
            self.assertEqual(base + m.Child(), "child")
            self.assertEqual(base + m.Inherited(), "left")
            self.assertEqual(m.Child() + base, "left")
            sized = m.Sized()
            self.assertEqual(len(sized), 4)
            self.assertEqual(base + sized, "sized")

    def test_equality_disables_default_hash_and_explicit_keys_work_in_dicts(self):
        with ulang.compile("""
pub class Key {
    let id: int = 0
    fn init(n: int) { self.id = n }
    fn __eq__(other: Key) -> bool: self.id == other.id
}
pub class Frozen: Key { fn __hash__() -> int: self.id }
pub class Changed: Frozen { fn __eq__(other: Key) -> bool: self.id == other.id }
pub class Hashed { fn __hash__() -> int: 17 }
pub class Rehashed: Hashed { fn __hash__() -> int: 23 }
pub class Plain {}
""") as m:
            a, b = m.Key(2), m.Key(2)
            self.assertEqual(a, b)
            self.assertFalse(a != b)
            self.assertNotIsInstance(a, Hashable)
            with self.assertRaises(TypeError):
                hash(a)
            self.assertEqual({m.Frozen(5): "yes"}[m.Frozen(5)], "yes")
            self.assertEqual(hash(m.Frozen(-1)), -2)
            self.assertNotIsInstance(m.Changed(7), Hashable)
            self.assertEqual((hash(m.Hashed()), hash(m.Rehashed())), (17, 23))
            self.assertEqual(len({m.Plain(), m.Plain()}), 2)

    def test_specialized_sequences_keep_explicit_reversal_and_membership(self):
        with ulang.compile("""
pub class Table<K> {
    let last: any = ()
    let _ulang_owner = 4
    fn __len__() -> int: 2
    fn __getitem__(key: K) -> K: key
    fn __delitem__(key: K) { self.last = key }
    fn __contains__(key: str) -> bool: key == "active"
    fn* __reversed__() -> Iterator<str> { yield "last"; yield "first" }
}
pub fn as_mapping(x: Table<str>) {}
pub fn echo(x: any) -> any: x
""") as m:
            table = m.Table()
            alias = m.echo(table)
            self.assertIs(alias, table)
            # A normal field can share the spelling of the bridge's private slot.
            self.assertEqual(alias._ulang_owner, 4)
            alias._ulang_owner = 9
            reverse = table.__reversed__
            self.assertEqual(list(table), [0, 1])
            self.assertEqual(list(reversed(table)), ["last", "first"])
            self.assertIn("active", table)
            m.as_mapping(table)
            self.assertIs(m.echo(table), table)
            self.assertEqual(m.echo(table)._ulang_owner, 9)
            with self.assertRaises(TypeError):
                iter(table)
            self.assertNotIn("hidden", table)
            self.assertEqual(list(reverse()), ["last", "first"])
            self.assertEqual(list(reversed(table)), ["last", "first"])
            del table["slot"]
            self.assertEqual(table.last, "slot")

    def test_delete_uses_index_only_for_integer_keys(self):
        with ulang.compile(INDEX + """
pub class Rows {
    let xs = [3, 4, 5]
    let __iter__ = || [999]
    fn __len__() -> int: len(self.xs)
    fn __getitem__(i: int) -> int: self.xs[i]
    fn __setitem__(i: int, x: int) { self.xs[i] = x }
    fn __delitem__(i: int = 0, *, gain: int = 1) -> int: self.xs.remove(i) * gain
    fn __contains__(x: int) -> bool: x in self.xs
}
pub class Mapping {
    let removed: any = ()
    fn __delitem__(key: any) { self.removed = key }
}
""") as m:
            index, rows = m.Position(1), m.Rows()
            rows[index] = 42
            self.assertIn(42, rows)
            self.assertEqual(rows[index], 42)
            del rows[index]
            self.assertEqual(list(rows), [3, 5])
            self.assertEqual(list(reversed(rows)), [5, 3])
            with self.assertRaises(TypeError):
                del rows[1.5]
            # Calling the bound U method directly keeps its full signature.
            self.assertEqual(rows.__delitem__(i=index, gain=2), 10)
            self.assertEqual(rows.__delitem__(), 3)
            mapping = m.Mapping()
            for key in (index, slice(1, 8, 2)):
                del mapping[key]
                self.assertIs(mapping.removed, key)

            class Closing:
                def __index__(self):
                    m.close()
                    return 0

            with self.assertRaisesRegex(ulang.RuntimeError, "closed|expired"):
                del rows[Closing()]

    def test_iterator_and_callable_keep_their_slots_and_length_hint(self):
        with ulang.compile("""
pub class Countdown {
    let n = 3
    fn __length_hint__() -> int: self.n
    fn __bool__() -> bool: self.n > 0
    fn __contains__(item: int) -> bool: item > 0 && item <= self.n
}
impl Iterator<int> for Countdown {
    fn next() -> Option<int> {
        if self.n == 0 { return None }
        self.n -= 1
        Some(self.n + 1)
    }
}
impl fn(step: int) -> int for Countdown { self.n + step }
""") as m:
            it = m.Countdown()
            self.assertIs(iter(it), it)
            self.assertTrue(it)
            self.assertIn(1, it)
            self.assertEqual(operator.length_hint(it), 3)
            self.assertEqual(next(it), 3)
            self.assertEqual(operator.length_hint(it), 2)
            self.assertEqual(it(5), 7)
            self.assertEqual(list(inspect.signature(it).parameters), ["step"])
            self.assertEqual(ulang.as_function(it)(3), 5)
            self.assertEqual(list(it), [2, 1])
            self.assertFalse(it)
            self.assertEqual(operator.length_hint(it), 0)

    def test_context_manager_receives_original_exception_and_can_suppress(self):
        with ulang.compile("""
pub class Manager {
    let report: any = ()
    let entered = 0
    fn init(report: any) { self.report = report }
    fn __enter__() -> Manager { self.entered += 1; self }
    fn __exit__(kind: any, error: any, trace: any) -> bool: self.report(kind, error, trace)
}
pub class Incomplete { fn __enter__() -> int: 1 }
""") as m:
            calls = []

            def report(kind, error, trace):
                calls.append((kind, error, trace))
                return kind is KeyError

            manager = m.Manager(report)
            with manager as entered:
                self.assertIs(entered, manager)
            self.assertEqual(calls, [(None, None, None)])
            hidden = KeyError("optional")
            with manager:
                raise hidden
            self.assertIs(calls[-1][0], KeyError)
            self.assertIs(calls[-1][1], hidden)
            self.assertIs(calls[-1][2], hidden.__traceback__)
            visible = ValueError("invalid")
            with self.assertRaises(ValueError) as exc, manager:
                raise visible
            self.assertIs(exc.exception, visible)
            self.assertEqual(manager.entered, 3)
            self.assertEqual(len(calls), 3)
            with self.assertRaises(TypeError), m.Incomplete():
                self.fail("entered a manager without __exit__")

    def test_declared_operation_types_can_be_collected_after_owner_shutdown(self):
        def transient():
            with ulang.compile("""
pub class Parent { fn __index__() -> int: 2 }
pub class Child: Parent { fn __index__() -> int: 5 }
pub class Keys<K> {
    fn __len__() -> int: 2
    fn __getitem__(key: K) -> K: key
    fn __str__() -> str: "keys"
}
pub fn as_mapping(keys: Keys<str>) {}
""") as m:
                parent, child, keys = m.Parent(), m.Child(), m.Keys()
                self.assertEqual((operator.index(parent), operator.index(child)), (2, 5))
                refs = [weakref.ref(type(x)) for x in (parent, child, keys)]
                m.as_mapping(keys)
                self.assertEqual(str(keys), "keys")
                return [*refs, weakref.ref(type(keys)), weakref.ref(keys)]

        refs = [ref for _ in range(3) for ref in transient()]
        # Dropping a child class can release a cache key containing its parent.
        for _ in range(4):
            gc.collect()
        self.assertEqual(sum(ref() is not None for ref in refs), 0)

    def test_python_failure_identity_reentry_and_expired_handles(self):
        class Ordinary:
            @property
            def __class__(self):
                raise AssertionError("inspected a spoofable class attribute")

            @property
            def _ulang_owner(self):
                raise AssertionError("probed an unrelated owner")

            def __getattr__(self, name):
                raise AssertionError(f"unexpected lookup of {name}")

        with ulang.compile("""
pub fn echo(value: any) -> any: value
pub class Position {
    let read: any = ()
    fn init(read: any) { self.read = read }
    fn __index__() -> int: self.read()
}
""") as m:
            marker = LookupError("bad position")

            def fail():
                raise marker

            with self.assertRaises(LookupError) as exc:
                operator.index(m.Position(fail))
            self.assertIs(exc.exception, marker)
            inner = m.Position(lambda: 9)
            host = Ordinary()
            self.assertIs(m.echo(host), host)
            self.assertNotIsInstance(host, m.Position)
            with ulang.compile("pub fn echo(value: any) -> any: value") as other:
                with self.assertRaisesRegex(TypeError, "different U interpreter"):
                    other.echo(inner)
            outer = m.Position(lambda: operator.index(inner) + 2)
            self.assertEqual(operator.index(outer), 11)
            with ThreadPoolExecutor(max_workers=1) as pool:
                with self.assertRaisesRegex(ulang.RuntimeError, "thread"):
                    pool.submit(operator.index, outer).result(timeout=10)
            self.assertEqual(operator.index(outer), 11)
        with self.assertRaisesRegex(ulang.RuntimeError, "closed|expired"):
            operator.index(outer)


@unittest.skipUnless(SCIENTIFIC, "requires --scientific with NumPy and CPU PyTorch")
class ScientificProtocols(unittest.TestCase):
    def test_integer_shape_and_slice_protocols(self):
        import numpy as np
        import torch

        with ulang.compile(INDEX) as m:
            width = m.Position(3)
            for values in (np.arange(12), torch.arange(12)):
                with self.subTest(backend=type(values)):
                    self.assertEqual(tuple(values.reshape(-1, width).shape), (4, 3))
                    self.assertEqual(values[width].item(), 3)
                    self.assertEqual(values[:width].tolist(), [0, 1, 2])

    def test_matrix_products_retain_tensor_identity_and_both_gradients(self):
        import numpy as np
        import torch

        with ulang.compile("""
pub class Factor {
    let matrix: any = ()
    fn init(matrix: any) { self.matrix = matrix }
    fn __matmul__(x: any) -> any: self.matrix @ x
    fn __rmatmul__(x: any) -> any: x @ self.matrix
}
""") as m:
            values = np.arange(6.0).reshape(2, 3)
            right = np.array([2., 3., -1.])
            np.testing.assert_array_equal(m.Factor(values) @ right, values @ right)
            a = torch.tensor(values, requires_grad=True)
            b = torch.tensor(right, requires_grad=True)
            left = m.Factor(a)
            self.assertIs(left.matrix, a)
            direct = a @ b
            expected = torch.autograd.grad(direct.square().sum(), (a, b))
            for result in (left @ b, a @ m.Factor(b)):
                torch.testing.assert_close(result, direct)
                actual = torch.autograd.grad(result.square().sum(), (a, b))
                torch.testing.assert_close(actual, expected)


if __name__ == "__main__":
    unittest.main(verbosity=2)
