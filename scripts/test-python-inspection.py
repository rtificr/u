"""Exercise Python inspection and owner boundaries on an installed U wheel."""

from collections.abc import Callable, Iterable, Iterator, Sized
from concurrent.futures import ThreadPoolExecutor
import gc
import inspect
from pathlib import Path
import tempfile
import typing
import unittest
import weakref

import ulang


MODEL = """
pub interface Scaler { fn score(x: int) -> int }
pub class Model {
    let weight = 3
    fn init(*, weight: int = 3) { self.weight = weight }
    fn add(y: int, /, scale: int = 4) -> int: self.weight + y * scale
}
impl Scaler for Model { fn score(x: int) -> int: x * self.weight }
pub class Child: Model { let bias = 2 }
pub class Other { fn score(x: int) -> int: x }
pub enum State: int {
    1: Ready
    2: Busy(int)
    3: Failed { message: str, code: int }
    fn label(state: State) -> str: "ok"
    fn version() -> int: 1
}
pub fn echo(x: any) -> any: x
"""


class InspectionTest(unittest.TestCase):
    def test_annotations_signatures_and_lazy_defaults(self):
        source = """
pub let count = 0
fn default_value() -> int { count += 1; count }
pub fn weighted(x: int, /, y: int = default_value(), *rest: int,
                factor: float = 2.0, **other: bool) -> int: x + y
pub let alias = weighted
pub fn dynamic(arg: any) -> any: arg
pub fn reserved(*, from: int) -> int: from
"""
        with ulang.compile(source, filename="model.u") as model:
            self.assertEqual(model.__name__, "model")
            callback = model.weighted
            self.assertIs(model.alias, callback)
            self.assertEqual(callback.__module__, "ulang")
            self.assertEqual(callback.__name__, "weighted")
            self.assertIn("weighted", repr(callback))
            annotations = dict(x=int, y=int, rest=int, factor=float, other=bool)
            annotations["return"] = int
            self.assertEqual(typing.get_type_hints(callback), annotations)
            self.assertEqual(inspect.get_annotations(callback), annotations)
            callback.__annotations__.clear()
            self.assertEqual(callback.__annotations__, annotations)
            self.assertEqual(model.dynamic.__annotations__, {})
            params = inspect.signature(callback).parameters
            self.assertIs(params["y"].default, Ellipsis)
            self.assertIs(params["factor"].default, Ellipsis)
            self.assertEqual(model.count, 0)
            self.assertEqual(callback(40), 41)
            self.assertEqual(callback(40), 42)
            self.assertEqual(model.reserved.__annotations__, {"return": int})
            self.assertEqual(model.reserved(**{"from": 42}), 42)

    def test_live_members_inheritance_and_declarations(self):
        with ulang.compile(MODEL) as m, ulang.compile(MODEL) as other:
            self.assertLessEqual(set(m.exports()), dict(inspect.getmembers(m)).keys())
            child = m.Child(weight=4)
            self.assertIsInstance(child, (m.Model, m.Scaler))
            self.assertIsInstance(child, m.Child)
            self.assertIsInstance(child, m.Scaler)
            self.assertNotIsInstance(m.Model(), m.Child)
            self.assertNotIsInstance(m.Other(), m.Scaler)
            self.assertNotIsInstance(child, other.Scaler)
            self.assertNotIsInstance(child, other.Model)
            self.assertNotIsInstance(None, m.Model)
            self.assertFalse(callable(m.Scaler))
            self.assertIs(m.echo(m.Scaler), m.Scaler)
            self.assertIs(m.echo(m.Model), m.Model)
            self.assertIs(m.echo(child), child)
            self.assertLessEqual({"bias", "weight", "score", "add"}, set(dir(child)))
            self.assertEqual(child.add.__qualname__, "Model.add")
            self.assertEqual(inspect.get_annotations(child.score), {"x": int, "return": int})
            self.assertEqual(inspect.signature(m.Child).return_annotation, "Child")
            self.assertIs(child.score, child.score)
            self.assertEqual(child.score(3), 12)
            child.weight = 7
            self.assertEqual(dict(inspect.getmembers(child))["weight"], 7)
            self.assertEqual(child.score(6), 42)
            with self.assertRaises(AttributeError):
                child.unknown = 3
            with self.assertRaises(TypeError):
                other.echo(m.Model)

    def test_nominal_types_in_independent_u_dependencies(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "peer.u").write_text(MODEL, encoding="utf-8")
            source = "use peer\n" + MODEL + """
pub let other = peer.Model
pub let foreign = peer.Ready
"""
            with ulang.compile(source, filename=root / "root.u") as m:
                self.assertIsInstance(m.Model(), m.Scaler)
                self.assertNotIsInstance(m.other(), m.Scaler)
                self.assertNotIsInstance(m.Model(), m.other)
                self.assertNotIsInstance(m.foreign, m.State)

    def test_enum_singletons_payloads_and_methods(self):
        with ulang.compile(MODEL) as m:
            state = m.State
            self.assertFalse(callable(state))
            self.assertIs(state, m.echo(state))
            self.assertIs(m.Ready, state.Ready)
            self.assertIs(m.Busy, state.Busy)
            self.assertIs(m.Ready, m.echo(m.Ready))
            self.assertIsInstance(m.Ready, state)
            self.assertIn("discriminator", dir(m.Ready))
            self.assertEqual(m.Ready.discriminator, 1)
            self.assertNotIn("version", dir(m.Ready))
            self.assertIn("version", dir(state))
            self.assertEqual(state.version(), 1)
            self.assertIs(state.label, state.label)
            self.assertIs(m.Ready.label, state.Ready.label)
            self.assertEqual(state.label(m.Ready), m.Ready.label())
            self.assertEqual(m.Ready.label.__qualname__, "State.label")
            self.assertEqual(list(inspect.signature(m.Ready.label).parameters), [])
            self.assertEqual(list(inspect.signature(state.label).parameters), ["state"])
            self.assertEqual(state.Busy.__qualname__, "State.Busy")
            self.assertEqual(state.Busy.__annotations__, {"arg0": int, "return": "State"})
            sig = inspect.signature(state.Busy)
            with self.assertRaises(TypeError):
                sig.bind(arg0=42)
            self.assertIsInstance(state.Busy(42), state)
            self.assertIsNot(state.Busy(42), state.Busy(42))
            sig = inspect.signature(state.Failed)
            with self.assertRaises(TypeError):
                sig.bind("bad", 42)
            args = sig.bind(code=7, message="bad")
            failure = state.Failed(**args.kwargs)
            self.assertIsInstance(failure, state)
            self.assertEqual(failure.discriminator, 3)

    def test_python_protocols_follow_actual_methods(self):
        source = """
pub class Plain { let factor = 4 }
pub class Length { fn __len__() -> int: 0 }
pub class Stream { fn __iter__() -> Iterator<int>: range(3) }
pub class Sequence {
    let values = [2, 3]
    fn __len__() -> int: len(self.values)
    fn __getitem__(i: int) -> int: self.values[i]
}
pub class Callable: Sequence {
    fn __setitem__(i: int, item: int) { self.values[i] = item }
}
impl fn(x: int) -> int for Callable { x * 2 }
pub class Mapping {
    fn __getitem__(key: str) -> str: key
}
pub class Count {
    let steps = 2
    fn __len__() -> int: self.steps
}
impl Iterator<int> for Count {
    fn next() -> Option<int> {
        self.steps--
        if self.steps >= 0: Some(self.steps) else: None
    }
}
impl fn(x: int) -> int for Count { x * 2 }
pub fn relay(x: any) -> any: x
"""
        with ulang.compile(source) as m:
            plain = m.Plain()
            self.assertNotIsInstance(plain, (Sized, Iterable, Callable))
            self.assertFalse(hasattr(plain, "__getitem__"))
            self.assertIsInstance(m.Length(), Sized)
            self.assertNotIsInstance(m.Length(), Iterable)
            self.assertFalse(m.Length())
            self.assertNotIsInstance(m.Stream(), Sized)
            self.assertEqual(list(m.Stream()), [0, 1, 2])
            self.assertFalse(hasattr(m.Sequence(), "__setitem__"))
            self.assertEqual(m.Mapping()["key"], "key")
            with self.assertRaises(TypeError):
                iter(m.Mapping())
            sequence = m.Callable()
            self.assertIs(m.relay(sequence), sequence)
            sequence[1] = sequence(21)
            self.assertEqual(list(sequence), [2, 42])
            iterator = m.Count()
            self.assertIsInstance(iterator, Iterator)
            self.assertIs(iter(iterator), iterator)
            self.assertEqual(iterator(21), 42)
            self.assertEqual(len(iterator), 2)
            self.assertEqual(list(iterator), [1, 0])
            ref = weakref.ref(sequence)
            del sequence
            gc.collect()
            self.assertIsNone(ref())

    def test_close_during_an_active_callback_revokes_retained_handles(self):
        source = MODEL + """
pub fn invoke(f: any) -> any: f()
pub fn create(f: any) -> any { f(); Model() }
"""
        with ulang.compile(source) as m:
            instance = m.Model()
            bound = instance.score
            declaration = m.Model

            def close_then_call():
                m.close()
                return bound(7)

            with self.assertRaisesRegex(ulang.RuntimeError, "expired|closed"):
                m.invoke(close_then_call)
            self.assertTrue(m.closed)
            for operation in (lambda: dir(instance), lambda: inspect.signature(bound),
                              lambda: isinstance(instance, declaration)):
                with self.assertRaises(ulang.RuntimeError):
                    operation()

        with ulang.compile(source) as m:
            with self.assertRaisesRegex(ulang.RuntimeError, "expired|closed"):
                m.create(m.close)

    def test_metadata_and_instance_checks_respect_owner_thread(self):
        with ulang.compile(MODEL) as m, ThreadPoolExecutor(max_workers=1) as pool:
            instance = m.Model()
            for fn, args in [(dir, (instance,)), (inspect.signature, (instance.score,)),
                             (isinstance, (instance, m.Model))]:
                with self.assertRaisesRegex(ulang.RuntimeError, "owning interpreter thread"):
                    pool.submit(fn, *args).result()
            self.assertEqual(instance.score(14), 42)


if __name__ == "__main__":
    unittest.main()
