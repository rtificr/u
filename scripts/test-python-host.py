"""Validate the installed U wheel in an ordinary Python process.

Run without dependencies for core contracts, or add --scientific with
NumPy, SciPy and CPU PyTorch installed. No test downloads external data.
"""

from collections.abc import Iterable
from concurrent.futures import ThreadPoolExecutor
import gc
import inspect
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import unittest
import weakref

import ulang


SCIENTIFIC = "--scientific" in sys.argv
if SCIENTIFIC:
    sys.argv.remove("--scientific")

COUNTER = """
let secret = 10
pub let total = 0
pub fn add(value: int, factor: int = 2) -> int {
    total += value * factor
    total
}
pub fn reset() { total = 0 }
pub fn invoke(f: any, x: int) -> int: f(x)
pub fn relay(data: any) -> any: data
"""

DATASET = """
pub class Rows {
    let values = [2, 3, 5]
    fn __getitem__(i: int) -> int: self.values[i]
    fn __setitem__(i: int, item: int) { self.values[i] = item }
}
pub class Dataset: Rows {
    fn __len__() -> int: len(self.values)
}
"""

GENERIC_KEYS = """
pub class Keys<K> {
    let last: any = ()
    let values: [K] = []
    fn __len__() -> int: 2
    fn __getitem__(key: K) -> K: key
    fn __setitem__(key: K, value: int) { self.last = key }
}
pub class Explicit<K> {
    fn __len__() -> int: 2
    fn __getitem__(key: K) -> K: key
    fn __iter__() -> [str]: ["left", "right"]
}
pub class Holder { let entry: Keys<str> = Keys() }
pub let names: Keys<str> = Keys()
pub fn as_mapping(obj: Keys<str>) {}
pub fn as_indexed(obj: Keys<int>) {}
pub fn as_explicit(obj: Explicit<str>) {}
pub fn echo(x: any) -> any: x
pub let numbers: Keys<int> = Keys()
"""


class ModuleTest(unittest.TestCase):
    def test_version_and_exports(self):
        project = Path(__file__).resolve().parents[1] / "Cargo.toml"
        version = tomllib.loads(project.read_text())["workspace"]["package"]["version"]
        self.assertEqual(ulang.__version__, version)
        with ulang.compile(COUNTER) as m:
            self.assertEqual(m.exports(), ("total", "add", "reset", "invoke", "relay"))
            self.assertFalse(m.closed)
            self.assertIn("add", dir(m))
            self.assertNotIn("secret", dir(m))
            self.assertFalse(hasattr(m, "secret"))
            with self.assertRaises(KeyError):
                m["secret"]
            self.assertEqual(list(inspect.signature(m.add).parameters), ["value", "factor"])
            self.assertIs(m.add, m["add"])
            self.assertEqual(m.add(3), 6)
            self.assertEqual(m.add(factor=4, value=2), 14)
            self.assertEqual(m.total, 14)
            self.assertIsNone(m.reset())
            self.assertEqual(m.total, 0)
            with self.assertRaises((TypeError, RuntimeError)):
                m.add("bad")
        self.assertTrue(m.closed)
        m.close()

    def test_context_manager_binding_recovers_objects_and_unwinds_at_conversion(self):
        source = """
pub class Batch { let size = 2 }
pub fn update(manager: any) -> int {
    with manager as value {
        let batch: Batch = value
        batch.size += 1
        return batch.size
    }
    -1
}
pub fn ignore(manager: any) { with manager {} }
pub fn nested(manager: any, inner: any) {
    with (manager, inner as value) { assert(false) }
}
"""
        events = []

        class Manager:
            suppress = False
            error = None

            def __init__(self, value):
                self.value = value

            def __enter__(self):
                events.append(("enter", self))
                if self.error:
                    raise self.error
                return self.value

            def __exit__(self, kind, value, tb):
                events.append(("exit", self, value))
                return self.suppress

        with ulang.compile(source) as owner, ulang.compile(source) as peer:
            batch = owner.Batch()
            valid = Manager(batch)
            self.assertEqual(owner.update(valid), 3)
            self.assertEqual(batch.size, 3)
            self.assertEqual(events, [("enter", valid), ("exit", valid, None)])
            events.clear()
            other = Manager(peer.Batch())
            # Unused values must not be converted or validated.
            owner.ignore(other)
            self.assertEqual(events, [("enter", other), ("exit", other, None)])
            events.clear()
            with self.assertRaisesRegex(TypeError, "different U interpreter") as caught:
                owner.nested(valid, other)
            self.assertEqual(events, [
                ("enter", valid), ("enter", other),
                ("exit", other, caught.exception), ("exit", valid, caught.exception),
            ])
            events.clear()
            other.suppress = True
            self.assertEqual(owner.update(other), -1)
            self.assertEqual(len(events), 2)
            self.assertIsInstance(events[-1][2], TypeError)
            events.clear()
            other.error = LookupError("enter failed")
            with self.assertRaises(LookupError) as failed:
                owner.nested(valid, other)
            self.assertIs(failed.exception, other.error)
            self.assertEqual(events, [
                ("enter", valid), ("enter", other), ("exit", valid, other.error),
            ])
            self.assertEqual(owner.update(valid), 4)

    def test_checked_wildcards_only_read_declared_exports(self):
        from types import ModuleType
        from unittest.mock import patch

        reads = []
        module = ModuleType("sensor_rows")

        def read(name):
            reads.append(name)
            if name == "offset":
                return 10
            if name == "scale":
                return lambda x: x * 2
            raise AssertionError(f"unexpected attribute read: {name}")

        module.__getattr__ = read
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder) / "main.u"
            source.write_text(
                "use sensor_rows.*\n"
                "pub fn values() -> [int]: collect(map(|n| scale(n) + offset, range(3)))\n",
                encoding="utf-8",
            )
            interface = source.with_name("sensor_rows.ui")
            interface.write_text(
                "module sensor_rows\nfn scale(n: int) -> int\nlet offset: int\n",
                encoding="utf-8",
            )
            with patch.dict(sys.modules, sensor_rows=module), ulang.load(source) as loaded:
                self.assertEqual(loaded.values(), [10, 12, 14])
                self.assertEqual(reads, ["offset", "scale"])

    def test_independent_loads_relative_imports_and_unicode_paths(self):
        with tempfile.TemporaryDirectory(prefix="u model ñ ") as tmp:
            path = Path(tmp) / "model.u"
            dep = path.with_name("local.u")
            dep.write_text("pub fn scale(x:int) -> int: 2*x\n", encoding="utf-8")
            path.write_text("use local\npub let n=local.scale(4)\npub fn inc() { n+=1 }")
            state = (sys.path[:], sys.argv[:], sys.prefix, sys.executable, os.getcwd())
            with ulang.load(path) as a, ulang.load(str(path)) as b:
                self.assertEqual(Path(a.__file__), path.resolve())
                a.inc()
                self.assertEqual((a.n, b.n), (9, 8))
                with ulang.compile("use local\npub let result=local.scale(7)", filename=path) as c:
                    self.assertEqual(c.result, 14)
                self.assertIn("pub let n=", path.read_text())
                dep.write_text("pub fn scale(x:int) -> int: 3*x\n")
                with ulang.load(path) as newer:
                    self.assertEqual(newer.n, 12)
                self.assertEqual(a.n, 9)
            self.assertEqual((sys.path, sys.argv, sys.prefix, sys.executable, os.getcwd()), state)

    def test_preflight_errors_and_original_exceptions(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            marker = root / "should not exist"
            effect = f'use pathlib.Path\nPath("{marker.as_posix()}").touch()\n'
            for body in ['let a:int="bad"', 'let broken =', 'extern c "native" { fn bad() -> int }']:
                with self.assertRaises(ulang.CompileError) as failure:
                    ulang.compile(effect + body, filename=root / "failure.u")
                self.assertFalse(marker.exists())
                self.assertIn("failure.u", str(failure.exception))
            with self.assertRaises(ulang.RuntimeError) as runtime:
                ulang.compile("let n = 4\nlet result = n/0", filename=root / "runtime.u")
            self.assertIn("runtime.u", str(runtime.exception))
            with self.assertRaises(ValueError):
                ulang.compile('use builtins\nbuiltins.int("nope")')

    def test_original_python_exceptions_report_only_propagated_u_locations(self):
        with self.assertRaises(ValueError) as init:
            ulang.compile('use builtins\nbuiltins.int("nope")', filename="failed init.u")
        self.assertTrue(init.exception.__notes__[-1].endswith("failed init.u:2"))
        failure = LookupError("missing sample")
        failure.add_note("original note")

        def fail():
            raise failure

        source = """use contextlib
use builtins
pub fn call(run:any) -> any {
    run()
}
pub fn nested(run:any) -> any: call(run)
pub fn suppressed(run:any) -> int {
    with contextlib.suppress(builtins.LookupError) { run() }
    42
}
pub fn caught(run:any) -> any {
    try: run()
    except builtins.LookupError as error: error
}
pub fn rethrow(run:any) -> any {
    try: run()
    except builtins.LookupError { raise }
}
"""
        with ulang.compile(source, filename="steps (λ).u") as m:
            self.assertEqual(m.suppressed(fail), 42)
            self.assertIs(m.caught(fail), failure)
            self.assertEqual(failure.__notes__, ["original note"])
            for callback in (m.nested, m.nested, m.rethrow, m.rethrow):
                try:
                    callback(fail)
                except LookupError as error:
                    self.assertIs(error, failure)
                    self.assertEqual(error.args, ("missing sample",))
                    self.assertIn("fail", [frame.function for frame in inspect.getinnerframes(error.__traceback__)])
                else:
                    self.fail("lost the original Python error")
            notes = failure.__notes__
            self.assertEqual(notes[0], "original note")
            self.assertTrue(notes[1].endswith("steps (λ).u:4"), notes)
            self.assertEqual(len(notes), len(set(notes)))

    def test_current_exception_survives_reentry_and_restores_the_python_caller(self):
        source = """
use builtins
use sys
pub fn current() -> any: sys.exception()
pub fn report(load:any, log:any) {
    try { load() } except builtins.LookupError as e { log(e) }
}
pub fn replace(load:any, replacement:any, log:any) {
    try { load() } except builtins.LookupError { raise replacement }
    finally { log(sys.exception()) }
}
pub fn clean(load:any, replacement:any) {
    try { load() } finally { raise replacement }
}
pub fn fail_in_handler(load:any, report:any) {
    try { load() } except builtins.LookupError { report() }
}
"""
        with ulang.compile(source) as m:
            seen = []

            def log(error):
                self.assertIs(sys.exception(), error)
                self.assertIs(m.current(), error)
                seen.append(error)

            def load():
                raise LookupError("missing sample")

            def failed_log():
                raise OSError("closed output")

            try:
                raise ArithmeticError("caller")
            except ArithmeticError as caller:
                m.report(load, log)
                self.assertIsInstance(seen[0], LookupError)
                self.assertIs(seen[0].__context__, caller)
                self.assertIs(sys.exception(), caller)
                replacement = ValueError("bad batch")
                with self.assertRaises(ValueError) as failure:
                    m.replace(load, replacement, log)
                self.assertIs(failure.exception, replacement)
                self.assertIs(seen[1], replacement)
                self.assertIsInstance(replacement.__context__, LookupError)
                self.assertIs(replacement.__context__.__context__, caller)
                self.assertIs(sys.exception(), caller)
                with self.assertRaises(ZeroDivisionError) as failure:
                    m.clean(load, ZeroDivisionError)
                self.assertIsInstance(failure.exception.__context__, LookupError)
                with self.assertRaises(OSError) as failure:
                    m.fail_in_handler(load, failed_log)
                self.assertIsInstance(failure.exception.__context__, LookupError)
                self.assertIs(sys.exception(), caller)
            self.assertIsNone(m.current())
            self.assertIsNone(sys.exception())

    def test_propagating_callbacks_skip_eager_traceback_rendering(self):
        rendered = []

        class Marker(Exception):
            def __str__(self):
                rendered.append(self)
                return "marker"

        cause, child = Marker(), Marker()
        issue = ExceptionGroup("batch", [child])

        def fail(_):
            raise issue from cause

        with ulang.compile("pub fn typed(f:fn(int)->int)->any:f") as m:
            callback = m.typed(fail)
            previous = None
            for _ in range(3):
                try:
                    callback(0)
                except ExceptionGroup as caught:
                    self.assertIs(caught, issue)
                    self.assertIs(caught.__cause__, cause)
                    self.assertIs(caught.exceptions[0], child)
                    current = caught.__traceback__
                    while current is not previous:
                        self.assertIsNotNone(current)
                        current = current.tb_next
                    previous = caught.__traceback__
                    self.assertIsNotNone(previous)
                else:
                    self.fail("lost Python exception")
        self.assertEqual(rendered, [])

    def test_raising_broken_error_string_preserves_the_original_failure(self):
        class Broken(Exception):
            def __str__(self):
                raise ValueError("could not display error")

        error = Broken()
        unraisable = []
        with ulang.compile("pub fn fail(error:any) { raise error }") as m:
            old = sys.unraisablehook
            try:
                sys.unraisablehook = unraisable.append
                with self.assertRaises(Broken) as caught:
                    m.fail(error)
            finally:
                sys.unraisablehook = old
        self.assertIs(caught.exception, error)
        self.assertEqual(unraisable, [])

    def test_exception_notes_are_bounded_and_do_not_use_user_hooks(self):
        hooks = []

        def forbidden(*args):
            hooks.append("unexpected lookup")
            raise AssertionError("unexpected exception metadata hook")

        class Guarded(RuntimeError):
            add_note = forbidden

            def __getattribute__(self, name):
                if name in ("__dict__", "__notes__", "add_note"):
                    forbidden()
                return super().__getattribute__(name)

            def __setattr__(self, name, value):
                if name in ("__dict__", "__notes__", "add_note"):
                    forbidden()
                return super().__setattr__(name, value)

        class CustomNotes(list):
            append = __contains__ = __iter__ = forbidden

        class Collision:
            __eq__ = forbidden

            def __hash__(self):
                return hash("__notes__")

        custom = RuntimeError()
        custom.__notes__ = CustomNotes()
        unusual = RuntimeError()
        vars(unusual)[Collision()] = "private"
        source = "\n".join(f"pub fn step{i}(error:any) {{ raise error }}" for i in range(12))
        with ulang.compile(source, filename="loop.u") as m:
            for failure in (Guarded(), custom, unusual):
                with self.assertRaises(RuntimeError) as result:
                    m.step0(failure)
                self.assertIs(result.exception, failure)
            self.assertEqual(hooks, [])
            self.assertEqual(len(custom.__notes__), 0)
            self.assertEqual(len(vars(unusual)), 1)
            repeated = RuntimeError("same instance")
            for i in range(12):
                with self.assertRaises(RuntimeError) as result:
                    m[f"step{i}"](repeated)
                self.assertIs(result.exception, repeated)
            self.assertEqual(len(repeated.__notes__), 8)
            self.assertTrue(repeated.__notes__[0].endswith("loop.u:1"))

    def test_reentry_original_exception_and_release(self):
        with ulang.compile(COUNTER) as m:
            self.assertEqual(m.invoke(lambda x: m.add(x), 6), 12)
            error = LookupError("in Python")
            def fail(_):
                raise error
            with self.assertRaises(LookupError) as result:
                m.invoke(fail, 2)
            self.assertIs(result.exception, error)
            self.assertEqual(m.invoke(lambda x: x + 1, 7), 8)
            handle = m.add
            with ThreadPoolExecutor(max_workers=1) as pool:
                with self.assertRaises(RuntimeError):
                    pool.submit(handle, 1).result(timeout=10)
                with self.assertRaises(RuntimeError):
                    pool.submit(lambda: m.total).result(timeout=10)
            self.assertEqual(handle(1), 14)
        with self.assertRaises(RuntimeError):
            handle(1)
        module = ulang.compile(COUNTER)
        handle = module.add
        del module
        gc.collect()
        with self.assertRaises(RuntimeError):
            handle(1)

    def test_contextual_closure_returned_to_python(self):
        source = """
pub fn offset(bias:int)->fn(int)->int { |x| x + bias }
pub fn halve()->fn(float)->float: |x| x / 2
pub fn overwrite(value:any)->fn(int)->int: |x| { x=value; 42 }
pub fn apply<T,U>(f:fn(T)->U, x:T)->U: f(x)
"""
        with ulang.compile(source) as m:
            transform = m.offset(7)
            self.assertEqual(list(map(transform, [1, 2, 3])), [8, 9, 10])
            self.assertEqual(m.apply(transform, 35), 42)
            self.assertEqual(m.halve()(7), 3.5)
            self.assertEqual(m.overwrite(3)(5), 42)
            with self.assertRaises((TypeError, RuntimeError)):
                transform("bad")
            with self.assertRaisesRegex((TypeError, RuntimeError), "expected int"):
                m.overwrite("bad")(5)
            self.assertEqual(transform(0), 7)
        with self.assertRaises(RuntimeError):
            transform(1)

    def test_matching_callback_contract_survives_repeated_python_round_trips(self):
        with ulang.compile("""
use python
pub fn plus(x: int) -> int: x + 1
pub fn typed(f: fn(int) -> int) -> fn(int) -> int: f
pub fn nested(rows: [[fn(int) -> int]]) -> [[fn(int) -> int]]: rows
pub fn relay(x: any) -> any: x
pub fn kept(x: any) -> any: python.keep(x)
pub fn marker(x: any) -> any: python.keep(x).marker
""") as model:
            for original in (abs, model.plus):
                callback = model.typed(original)
                previous = []
                for _ in range(64):
                    previous.append(weakref.ref(callback))
                    row = [model.typed(callback)]
                    callback = model.nested([row, row])[1][0]
                del row
                gc.collect()
                self.assertEqual(callback(-4), original(-4))
                # An equivalent check must not keep every earlier wrapper alive.
                live = {id(ref()) for ref in previous if ref() is not None}
                self.assertLessEqual(len(live), 2)
                with self.assertRaisesRegex(ulang.RuntimeError, "expected int"):
                    callback(True)
                callback.marker = object()
                self.assertIs(model.relay(callback), callback)
                self.assertIs(model.kept(callback), callback)
                self.assertIs(model.marker(callback), callback.marker)

    def test_different_callback_contracts_still_check_arguments_and_results(self):
        source = """
pub fn strict(f: fn(int) -> int) -> fn(int) -> int: f
pub fn loose(f: fn(any) -> any) -> fn(any) -> any: f
pub fn widen(f: fn(int) -> float) -> fn(int) -> float: f
"""
        with ulang.compile(source) as model, ulang.compile(source) as peer:
            calls = []

            def record(value):
                calls.append(value)
                return "bad" if value < 0 else value + 1

            for inner, outer in ((model.strict, model.loose), (model.loose, model.strict)):
                calls.clear()
                checked = record
                for _ in range(64):
                    checked = outer(inner(checked))
                with self.assertRaisesRegex(ulang.RuntimeError, "expected int"):
                    checked(True)
                self.assertEqual(calls, [])
                with self.assertRaisesRegex(ulang.RuntimeError, "expected int"):
                    checked(-1)
                self.assertEqual(checked(4), 5)
                self.assertEqual(calls, [-1, 4])
                with self.assertRaisesRegex(TypeError, "different U interpreter"):
                    peer.strict(checked)
            self.assertIs(type(model.widen(model.strict(abs))(-2)), float)
            with self.assertRaisesRegex(ulang.RuntimeError, "expected int, found float"):
                model.strict(model.widen(abs))(-2)
        with self.assertRaisesRegex(ulang.RuntimeError, "expired"):
            checked(1)

    def test_callback_contracts_distinguish_imported_owners_and_aliases(self):
        declaration = """
pub class Item {}
pub fn check(f: fn(Item) -> Item) -> any: f
"""
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name in ("first", "second"):
                (root / f"{name}.u").write_text(declaration, encoding="utf-8")
            source = """
use first
use second
use first.Item as A
use first.Item as B
pub fn a(f: fn(A) -> A) -> any: f
pub fn b(f: fn(B) -> B) -> any: f
pub fn left(f: any) -> any: first.check(f)
pub fn right(f: any) -> any: second.check(f)
pub fn items() -> any: (A(), second.Item())
"""
            with ulang.compile(source, filename=root / "main.u") as model:
                calls = []

                def identity(value):
                    calls.append(value)
                    return value

                same = different = identity
                for _ in range(64):
                    same = model.a(model.b(same))
                    different = model.left(model.right(different))
                left, right = model.items()
                self.assertIs(same(left), left)
                with self.assertRaisesRegex(ulang.RuntimeError, "expected A|expected B"):
                    same(right)
                for item in (left, right):
                    with self.assertRaisesRegex(ulang.RuntimeError, "expected Item.*different declarations"):
                        different(item)
                self.assertEqual(calls, [left])

    def test_identity_and_owned_values(self):
        class Payload:
            pass
        with ulang.compile(COUNTER) as m:
            value = Payload()
            ref = weakref.ref(value)
            self.assertIs(m.relay(value), value)
            del value
            gc.collect()
            self.assertIsNone(ref())
            aliased = [1]
            graph = [aliased, aliased]
            self.assertIs(m.relay(graph), graph)
            self.assertEqual(m.relay({"points": [(1, True), (2, None)]}), {"points": [(1, True), (2, None)]})
            self.assertEqual(m.relay(10**120), 10**120)

    def test_live_host_wrappers_follow_u_argument_rules_on_the_next_call(self):
        with ulang.compile("""
pub class Sample { let data = [1] }
pub fn edit(item: Sample) -> Sample {
    item.data.push(2)
    item
}
fn append(item: &Sample) { item.data.push(3) }
pub fn forward(item: Sample) -> Sample: edit(item)
pub fn share(item: Sample) { append(&item) }
""") as model:
            sample = model.Sample()
            self.assertIs(model.edit(sample), sample)
            self.assertEqual(sample.data, [1, 2])
            draft = model.forward(sample)
            self.assertIsNot(draft, sample)
            self.assertEqual(draft.data, [1, 2, 2])
            model.share(sample)
            self.assertEqual(sample.data, [1, 2, 3])
            self.assertEqual(draft.data, [1, 2, 2])

    def test_exported_collection_views_become_independent_python_lists(self):
        with ulang.compile("""
let table = {"x": [1], "y": [2]}
pub fn rows() -> [[int]]: table.as_values().as_reversed()
pub fn pairs() -> [(str, [int])]: table.as_items()
pub fn change() { table["x"].push(3) }
""") as model:
            rows, pairs = model.rows(), model.pairs()
            self.assertEqual(rows, [[2], [1]])
            self.assertEqual(pairs, [("x", [1]), ("y", [2])])
            rows[0].append(4)
            pairs[0][1].append(5)
            model.change()
            self.assertEqual(rows, [[2, 4], [1]])
            self.assertEqual(pairs, [("x", [1, 5]), ("y", [2])])
            self.assertEqual(model.rows(), [[2], [1, 3]])

    def test_typed_batches_copy_repeated_rows_without_changing_dynamic_identity(self):
        with ulang.compile("""
pub fn relay(x: any) -> any: x
pub fn labels(records: [(str, int)]) -> [int]: [label for (text, label) in records]
pub fn append(batch: [[int]]) -> [[int]] {
    batch[0].append(9)
    batch
}
pub fn pair(rows: ([int], [int])) -> ([int], [int]): rows
pub fn scale(batch: Dict<str, [float]>) -> Dict<str, [float]>: batch
""") as model:
            item = ("mic", 0)
            records = [item, item, ("screen", 1)]
            self.assertEqual(model.labels(records), [0, 0, 1])
            self.assertIs(model.relay(records), records)
            row = [3]
            original = [row, row]
            self.assertEqual(model.append(original), [[3, 9], [3]])
            self.assertEqual(row, [3])
            self.assertIs(model.relay(original), original)
            first, second = model.pair((row, row))
            self.assertIsNot(first, row)
            self.assertIsNot(first, second)
            data = {"a": row, "b": row}
            result = model.scale(data)
            self.assertIsInstance(result["a"][0], float)
            result["a"].append(5)
            self.assertEqual(result["b"], [3.0])
            self.assertIs(model.relay(data), data)
            self.assertIs(data["a"], data["b"])
            self.assertEqual(row, [3])

    def test_batch_failures_report_locations_without_displaying_data_or_calling_hooks(self):
        hooks = []

        def forbidden(*args):
            hooks.append("called")
            raise AssertionError("unexpected Python protocol call")

        class Subclass(list):
            __iter__ = __getitem__ = __len__ = __str__ = __repr__ = forbidden

        class Impostor:
            __class__ = property(forbidden)
            __index__ = __int__ = __float__ = __str__ = __repr__ = forbidden

        with ulang.compile("""
pub fn labels(records: [(str, int)]) -> int: len(records)
pub fn ids(data: Dict<str, [int]>) -> int: len(data)
pub fn count(batch: [any]) -> int: len(batch)
pub fn text(value: str) -> str: value
pub fn relay(x: any) -> any: x
""") as model:
            label = ("test", 2)
            with self.assertRaises(RuntimeError) as error:
                model.labels(records=[label, label, ("confidential", Impostor())])
            message = str(error.exception)
            self.assertIn("records[2][1]: expected int, found ", message)
            self.assertIn("Impostor", message)
            self.assertNotIn("confidential", message)
            with self.assertRaises(RuntimeError) as error:
                model.ids({"private-key": [0, "private-value"]})
            message = str(error.exception)
            self.assertIn("data[value 0][1]: expected int, found str", message)
            self.assertNotIn("private-", message)
            with self.assertRaisesRegex(RuntimeError, "Subclass"):
                model.count(Subclass())
            self.assertEqual(hooks, [])
            with self.assertRaisesRegex(RuntimeError, "signed 64-bit"):
                model.ids({"hidden": [2**70]})
            with self.assertRaisesRegex(RuntimeError, "UTF-8"):
                model.text("\ud800")
            cycle = []
            cycle.append({"self": cycle})
            with self.assertRaisesRegex(RuntimeError, "cyclic"):
                model.count(cycle)
            self.assertIs(model.relay(cycle), cycle)
            self.assertEqual(model.count([1, 2]), 2)

    def test_repeated_rows_cannot_hide_a_foreign_callback_owner(self):
        with ulang.compile("pub fn count(batch:[any])->int:len(batch)") as owner:
            other = ulang.compile("pub fn value()->int:1")
            try:
                shared = ["sample"]
                graph = [shared, shared, other.value]
                with self.assertRaisesRegex(TypeError, "different U interpreter"):
                    owner.count(graph)
            finally:
                other.close()
            with self.assertRaisesRegex(RuntimeError, "expired"):
                owner.count(graph)
            self.assertEqual(owner.count([shared, shared]), 2)

    def test_variadic_signature_and_forwarding(self):
        source = """
pub fn forward(fn_target:any, /, *items:any, scale:int=2, **config:any) -> any {
    fn_target(...items, scale:scale, ...:config)
}
pub fn summarize(*values:int, **weights:float) -> (int, float) {
    (sum(values), sum(weights.values(), 0.0))
}
"""
        with ulang.compile(source) as m:
            formals = inspect.signature(m.forward).parameters
            self.assertEqual([p.kind for p in formals.values()], [
                inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.VAR_POSITIONAL,
                inspect.Parameter.KEYWORD_ONLY, inspect.Parameter.VAR_KEYWORD,
            ])
            def echo(*items, **config):
                return items, config
            self.assertEqual(m.forward(echo, 1, 2, fn_target="ok"),
                             ((1, 2), {"scale": 2, "fn_target": "ok"}))
            self.assertEqual(m.summarize(), (0, 0.0))
            self.assertEqual(m.summarize(1, 2, a=4, b=0.25), (3, 4.25))
            with self.assertRaises((TypeError, RuntimeError)):
                m.summarize(1, "oops")

    def test_caught_exceptions_preserve_traceback_and_run_finally_once(self):
        source = """
use builtins
pub let trail = []
pub fn lookup(read:any) -> any {
    try: read()
    except builtins.KeyError as error: error
    finally { trail.append("lookup") }
}
pub fn again(read:any, clean:any) {
    try: read()
    except builtins.LookupError as e {
        trail.append("matched")
        raise
    }
    finally { clean() }
}
pub fn fail(exception:any): raise exception
"""
        error = KeyError("layers")
        def missing():
            raise error
        with ulang.compile(source) as m:
            self.assertIs(m.lookup(missing), error)
            seen = []
            try:
                m.again(missing, lambda: seen.append(1))
            except KeyError as caught:
                self.assertIs(caught, error)
                names = []
                tb = caught.__traceback__
                while tb is not None:
                    names.append(tb.tb_frame.f_code.co_name)
                    tb = tb.tb_next
                self.assertIn("missing", names)
            else:
                self.fail("expected KeyError")
            self.assertEqual(seen, [1])
            self.assertEqual(m.trail, ["lookup", "matched"])
            with self.assertRaises(KeyError) as r:
                m.fail(error)
            self.assertIs(r.exception, error)
            with self.assertRaises(SystemExit) as r:
                m.fail(SystemExit(37))
            self.assertEqual(r.exception.code, 37)
            with self.assertRaises(ulang.RuntimeError):
                m.fail("local")
            self.assertEqual(m.lookup(lambda: 99), 99)

    def test_lazy_python_sources_and_u_generators(self):
        seen = []
        def source():
            for i in range(8):
                seen.append(i)
                yield (i, i * i)

        with ulang.compile("""
pub fn batches(source: any) -> Iterator<int>: (v for i, v in source if i%2 == 1)
pub fn scaled(n: int) -> Iterator<int>: (i*n for i in range(1000000000))
pub fn fail() -> Iterator<int>: (12/x for x in [2, 0, 4])
""") as m:
            batches = m.batches(source())
            self.assertEqual(seen, [])
            self.assertEqual(next(batches), 1)
            self.assertEqual(seen, [0, 1])
            self.assertEqual(list(batches), [9, 25, 49])
            huge = m.scaled(21)
            self.assertEqual([next(huge) for _ in range(3)], [0, 21, 42])
            broken = m.fail()
            self.assertEqual(next(broken), 6)
            with self.assertRaises(RuntimeError):
                next(broken)
            self.assertEqual(list(broken), [])
        with self.assertRaises(RuntimeError):
            next(huge)

    def test_repeated_iterator_contracts_share_a_lazy_recoverable_cursor(self):
        with ulang.compile("""
pub fn typed(rows: Iterator<[int]>) -> Iterator<[int]>: rows
pub fn loose(rows: Iterator<[any]>) -> Iterator<[any]>: rows
""") as model:
            for inner, outer in ((model.typed, model.loose), (model.loose, model.typed)):
                source = iter([[0], [1], [True], [3], [4]])
                rows = source
                for _ in range(64):
                    rows = outer(inner(rows))
                self.assertEqual(next(source), [0])
                self.assertEqual(next(rows), [1])
                with self.assertRaisesRegex(ulang.RuntimeError, "expected int, found bool"):
                    next(rows)
                self.assertEqual(next(rows), [3])
                self.assertEqual(list(source), [[4]])
                self.assertEqual(list(rows), [])

    def test_interpolating_python_objects_and_preserving_format_errors(self):
        import datetime
        events = []
        failure = ValueError("format rejected")

        class Metric:
            def __format__(self, spec):
                events.append(spec)
                if spec == "fail":
                    raise failure
                return "[" + spec + "]"

        with ulang.compile("""
pub fn show(m: any, day: any) -> str: f"{day:%Y-%m-%d} {m} {m:μs / step}"
pub fn fail(m: any) -> str: f"{m:one} {m:fail} {m:skipped}"
pub fn recover(m: any) -> any {
    try { f"{m:fail}" } except as error { error }
}
""") as model:
            metric = Metric()
            output = model.show(metric, datetime.date(2025, 5, 31))
            self.assertEqual(output, "2025-05-31 [] [μs / step]")
            with self.assertRaises(ValueError) as caught:
                model.fail(metric)
            self.assertIs(caught.exception, failure)
            self.assertIs(model.recover(metric), failure)
            self.assertEqual(events, ["", "μs / step", "one", "fail", "fail"])

    def test_rich_chains_keep_comparison_objects_and_only_test_intermediate_truth_once(self):
        events = []

        class Truth:
            def __init__(self, name, value):
                self.name, self.value = name, value

            def __bool__(self):
                events.append(("bool", self.name))
                if isinstance(self.value, Exception):
                    raise self.value
                return self.value

        class Item:
            def __init__(self, name, result):
                self.name, self.result = name, result

            def __lt__(self, other):
                events.append((self.name, other.name))
                return self.result

        with ulang.compile("""
pub fn compare(a:any, b:any, c:any) -> any: a < b < c
pub fn choose(a:any, b:any, c:any) -> int: if a < b < c { 1 } else { 0 }
""") as model:
            first = Truth("first", False)
            last = Truth("last", True)
            a, b, c = Item("a", first), Item("b", last), Item("c", None)
            self.assertIs(model.compare(a, b, c), first)
            self.assertEqual(events, [("a", "b"), ("bool", "first")])
            events.clear()
            self.assertEqual(model.choose(a, b, c), 0)
            self.assertEqual(events, [("a", "b"), ("bool", "first")])
            first.value = True
            events.clear()
            self.assertIs(model.compare(a, b, c), last)
            self.assertEqual(events, [("a", "b"), ("bool", "first"), ("b", "c")])
            events.clear()
            self.assertEqual(model.choose(a, b, c), 1)
            self.assertEqual(events, [
                ("a", "b"), ("bool", "first"), ("b", "c"), ("bool", "last")
            ])
            events.clear()
            first.value = LookupError("cannot reduce comparison")
            with self.assertRaises(LookupError) as caught:
                model.compare(a, b, c)
            self.assertIs(caught.exception, first.value)
            self.assertEqual(events, [("a", "b"), ("bool", "first")])

    def test_streaming_string_join_stops_at_the_first_error(self):
        seen = []

        def parts():
            for item in ["αβ", "", "γ", 8, "unreached"]:
                seen.append(item)
                yield item

        with ulang.compile("""
pub fn merge(xs: any) -> str: " | ".join(xs)
pub fn tokenize(line: str) -> [str]: line.split()
""") as module:
            self.assertEqual(module.merge(iter(["green", "", "red"])), "green |  | red")
            self.assertEqual(module.tokenize("  猫\t🌊\u2002blue\n"), ["猫", "🌊", "blue"])
            with self.assertRaisesRegex(RuntimeError, "expected str at index 3"):
                module.merge(parts())
            self.assertEqual(seen, ["αβ", "", "γ", 8])

    def test_python_membership_and_item_protocols(self):
        events = []
        error = LookupError("membership failed")

        class Records:
            def __contains__(self, key):
                events.append(("find", key))
                if key == -1:
                    raise error
                return key == 42

            def __setitem__(self, key, data):
                events.append(("write", key, data))

        with ulang.compile("""
pub fn missing(x:any, v:int) -> bool: v not in x
pub fn store(x:any) { x[1::2]=[4,5,6] }
""") as model:
            x = Records()
            self.assertFalse(model.missing(x, 42))
            self.assertTrue(model.missing(x, 12))
            with self.assertRaises(LookupError) as caught:
                model.missing(x, -1)
            self.assertIs(caught.exception, error)
            model.store(x)
            self.assertEqual(events, [
                ("find", 42), ("find", 12), ("find", -1),
                ("write", slice(1, None, 2), [4, 5, 6]),
            ])
            it = iter([1, 4, 5])
            self.assertFalse(model.missing(it, 4))
            self.assertEqual(list(it), [5])

    def test_multidimensional_slice_syntax_uses_real_slices_and_keeps_bounds(self):
        import builtins

        class Bound:
            def __index__(self):
                raise AssertionError("the host decides whether to convert a slice bound")

        class Indexer:
            def __getitem__(self, key):
                return key

            def __setitem__(self, key, value):
                self.write = key, value

        def forbidden(*args):
            raise AssertionError("subscript syntax must not resolve builtins.slice")

        data = Indexer()
        left, right, step = Bound(), Bound(), Bound()
        with ulang.compile("""
pub fn view(x:any, left:any, right:any, step:any) -> any: x[:,left:right:step,...]
pub fn write(x:any, value:any) { x[1::2, :, ::-1] = value }
""") as model:
            original = builtins.slice
            try:
                builtins.slice = forbidden
                key = model.view(data, left, right, step)
                model.write(data, left)
            finally:
                builtins.slice = original
            self.assertEqual(key, (slice(None), slice(left, right, step), Ellipsis))
            self.assertIs(key[1].start, left)
            self.assertIs(key[1].stop, right)
            self.assertIs(key[1].step, step)
            self.assertEqual(data.write, ((slice(1, None, 2), slice(None), slice(None, None, -1)), left))

    def test_keyword_calls_with_short_and_long_positional_prefixes(self):
        token = object()
        counts = []

        def receive(*args, **options):
            counts.append(len(args))
            self.assertEqual(list(options), ["last", "tag"])
            self.assertIs(options["last"], token)
            self.assertEqual(options["tag"], len(args))
            self.assertTrue(all(arg is token for arg in args))
            return args

        for size in range(7):
            prefix = "arg, " * size
            code = f"pub fn call(f:any, arg:any) -> any: f({prefix}last:arg, tag:{size})"
            with ulang.compile(code) as model:
                self.assertEqual(model.call(receive, token), (token,) * size)
        self.assertEqual(counts, list(range(7)))

    def test_only_integer_subscript_keys_request_the_python_index_protocol(self):
        events = []
        failure = LookupError("index failed")

        class Index:
            def __index__(self):
                events.append("index")
                return -1

        class Broken:
            def __index__(self):
                raise failure

        class Lossy:
            def __int__(self):
                raise AssertionError("lossy conversion")

        with ulang.compile(DATASET + """
pub fn regular(i: int) -> int: i
pub class Echo {
    let last: any = ()
    fn __getitem__(key: any) -> any: key
    fn __setitem__(key: any, value: int) { self.last = key }
}
pub enum Positions {
    Row
    fn __len__(row: Positions) -> int: 2
    fn __getitem__(row: Positions, i: int) -> int: i
}
""") as m:
            data, echo = m.Dataset(), m.Echo()
            key = Index()
            for opaque in (key, slice(1, 3), True):
                self.assertIs(echo[opaque], opaque)
                echo[opaque] = 7
                self.assertIs(echo.last, opaque)
            with self.assertRaisesRegex(ulang.RuntimeError, "expected int"):
                m.regular(key)
            with self.assertRaisesRegex(ulang.RuntimeError, "expected int"):
                data[0] = key
            self.assertEqual(events, [])
            data[key] = 7
            self.assertEqual(data[key], 7)
            self.assertEqual(m.Row[key], -1)
            self.assertEqual(events, ["index"] * 3)
            self.assertEqual((data[False], data[True]), (2, 3))
            self.assertEqual(list(reversed(data)), [7, 3, 2])
            self.assertEqual(list(m.Row), [0, 1])
            for n in (-(1 << 63), (1 << 63) - 1):
                self.assertEqual(m.Row[n], n)
            for n in (-(1 << 63) - 1, 1 << 63):
                with self.assertRaises(OverflowError):
                    data[n] = 9
            for bad in (1.0, "1", slice(None), Lossy()):
                with self.assertRaises(TypeError):
                    data[bad]
            with self.assertRaises(LookupError) as caught:
                data[Broken()] = 19
            self.assertIs(caught.exception, failure)
            self.assertEqual(list(data), [2, 3, 7])

    def test_index_hooks_can_reenter_and_close_the_owner(self):
        with ulang.compile(DATASET + "pub fn invoke(op: any) -> any: op()") as m:
            data = m.Dataset()

            class Reentrant:
                def __index__(self):
                    data[1] = 11
                    return 1

            class Closing:
                def __index__(self):
                    m.close()
                    return 0

            self.assertEqual(data[Reentrant()], 11)
            with self.assertRaisesRegex(ulang.RuntimeError, "closed|expired"):
                m.invoke(lambda: data[Closing()])

    def test_sized_mappings_iterate_only_with_an_explicit_iterator(self):
        with ulang.compile("""
pub class Mapping {
    fn __len__() -> int: 2
    fn __getitem__(key: str) -> str: key
}
pub class Keys: Mapping { fn __iter__() -> [str]: ["a", "b"] }
pub enum Named {
    Record
    fn __len__(r: Named) -> int: 2
    fn __getitem__(r: Named, key: str) -> str: key
}
pub class Dynamic {
    fn __len__() -> int: 2
    fn __getitem__(key: any, factor: int = 2) -> any: key
}
pub class Multi {
    fn __len__() -> int: 2
    fn __getitem__(i: int, j: int) -> int: i + j
}
""") as m:
            for mapping in (m.Mapping(), m.Record):
                self.assertEqual(len(mapping), 2)
                self.assertEqual(mapping["label"], "label")
                self.assertNotIsInstance(mapping, Iterable)
                with self.assertRaises(TypeError):
                    iter(mapping)
                with self.assertRaises(TypeError):
                    reversed(mapping)
            self.assertEqual(list(m.Keys()), ["a", "b"])
            self.assertEqual(list(m.Dynamic()), [0, 1])
            self.assertNotIsInstance(m.Multi(), Iterable)

    def test_generic_key_specialization_updates_existing_aliases_and_iterators(self):
        with ulang.compile(GENERIC_KEYS) as m:
            obj, peer = m.Keys(), m.Keys()
            alias = m.echo(obj)
            ref = weakref.ref(obj)
            self.assertIs(alias, obj)
            self.assertIs(type(obj), type(peer))
            self.assertIsInstance(obj, Iterable)
            forward, backward = iter(obj), reversed(obj)
            self.assertEqual(next(forward), 0)
            self.assertEqual(next(backward), 1)
            old_get = obj.__getitem__
            m.as_mapping(obj)  # No return value needed to refresh the wrapper.
            self.assertIs(ref(), alias)
            self.assertIs(m.echo(obj), alias)
            self.assertIs(type(alias), type(m.names))
            self.assertNotIsInstance(alias, Iterable)
            self.assertEqual(old_get("field"), "field")
            alias["label"] = 1
            self.assertEqual(obj.last, "label")
            for operation in (iter, reversed):
                with self.assertRaises(TypeError):
                    operation(alias)
            for cursor in (forward, backward):
                with self.assertRaises(TypeError):
                    next(cursor)
            self.assertEqual(list(peer), [0, 1])
            explicit = m.Explicit()
            m.as_explicit(explicit)
            self.assertIsInstance(explicit, Iterable)
            self.assertEqual(list(explicit), ["left", "right"])
            with self.assertRaises(TypeError):
                reversed(explicit)
            peer_ref = weakref.ref(peer)
            del peer
            gc.collect()
            self.assertIsNone(peer_ref())

    def test_generic_keys_use_the_committed_type_and_allow_retry_after_failure(self):
        calls = []

        class Index:
            def __index__(self):
                calls.append("index")
                return 7

        with ulang.compile(GENERIC_KEYS) as m:
            key = Index()
            obj = m.Keys()
            get, put = obj.__getitem__, obj.__setitem__
            self.assertIs(get(key), key)
            put(key, 3)
            self.assertIs(obj.last, key)
            self.assertEqual(calls, [])
            m.as_indexed(obj)
            self.assertEqual(get(key), 7)
            put(key, 5)
            self.assertEqual(obj.last, 7)
            self.assertEqual(m.numbers[key], 7)
            self.assertEqual(calls, ["index"] * 3)
            self.assertEqual(list(obj), [0, 1])
            pending = m.Keys()
            pending.values = [1]
            with self.assertRaisesRegex(ulang.RuntimeError, "expected str"):
                m.as_mapping(pending)
            self.assertEqual(list(pending), [0, 1])
            pending.values = []
            m.as_mapping(pending)
            self.assertNotIsInstance(pending, Iterable)
            self.assertIsInstance(obj, Iterable)

    def test_specialization_during_first_export_preserves_one_live_wrapper(self):
        source = GENERIC_KEYS + """
pub let pending = Keys()
fn specialize(obj: &Keys<str>) {}
pub fn commit() { specialize(&pending) }
"""
        for fetch_alias in (False, True):
            with ulang.compile(source) as m:
                aliases = []

                def trace(frame, event, arg):
                    if event == "call" and frame.f_code.co_name == "_protocol_type" and not aliases:
                        aliases.append(m.pending if fetch_alias else None)
                        m.commit()

                previous = sys.gettrace()
                try:
                    sys.settrace(trace)
                    obj = m.pending
                finally:
                    sys.settrace(previous)
                self.assertEqual(len(aliases), 1)
                if fetch_alias:
                    self.assertIs(aliases[0], obj)
                self.assertIs(obj, m.pending)
                self.assertNotIsInstance(obj, Iterable)

    def test_audit_veto_preserves_exception_and_guards_iteration(self):
        # Audit hooks cannot be removed, so exercise this path in a child.
        probe = """
import sys
import ulang

with ulang.compile(sys.argv[1]) as m:
    direct, field, holder = m.Keys(), m.Keys(), m.Holder()
    veto = PermissionError("class update blocked")
    changes = []

    def audit(event, args):
        if event == "object.__setattr__" and args[1] == "__class__":
            obj = args[0]
            if obj is direct or obj is field:
                assert m.echo(obj) is obj
                assert obj["ok"] == "ok"
                changes.append(obj)
                raise veto

    sys.addaudithook(audit)
    for obj in (direct, field):
        cursor = iter(obj)
        original = type(obj)
        try:
            if obj is direct:
                m.as_mapping(obj)
            else:
                holder.entry = obj
        except PermissionError as error:
            assert error is veto
        else:
            raise AssertionError("missing audit failure")
        assert type(obj) is original
        for operation, argument in ((iter, obj), (reversed, obj), (next, cursor)):
            try:
                operation(argument)
            except TypeError:
                pass
            else:
                raise AssertionError("unexpected integer iteration")
        m.as_mapping(obj)
    assert changes == [direct, field]
"""
        subprocess.run([sys.executable, "-B", "-c", probe, GENERIC_KEYS], check=True, timeout=30)

    def test_instances_iterators_and_colliding_names(self):
        source = """
pub class Scale {
    let factor: int = 1
    fn init(n: int) { self.factor=n }
    fn apply(v: int) -> int: self.factor*v
}
pub fn read(model: Scale) -> int: model.factor
pub fn stream(n:int) -> Iterator<int>: range(n)
pub let close = 12
"""
        with ulang.compile(source) as model:
            self.assertEqual(model["close"], 12)
            scale = model.Scale(4)
            self.assertEqual(scale.apply(5), 20)
            scale.factor = 7
            self.assertEqual(model.read(scale), 7)
            self.assertEqual(list(model.stream(4)), [0, 1, 2, 3])
        with self.assertRaises(RuntimeError):
            scale.apply(1)


class FunctionAdapterTest(unittest.TestCase):
    def adapt(self, callback):
        function = ulang.as_function(callback)
        self.assertTrue(inspect.isfunction(function))
        self.assertIs(inspect.unwrap(function), function)
        self.assertFalse(hasattr(function, "__wrapped__"))
        self.assertEqual(function.__name__, callback.__name__)
        self.assertEqual(function.__qualname__, callback.__qualname__)
        self.assertEqual(function.__annotations__, callback.__annotations__)
        self.assertEqual(function.__signature__, inspect.signature(callback))
        self.assertEqual(inspect.signature(function), inspect.signature(callback))
        return function

    def test_selected_inputs_preserve_real_slots_and_omit_lazy_defaults(self):
        with ulang.compile("""
use python
pub let count = 0
fn tick() -> int { count += 1; count }
pub fn combine(head:int, /, skip:int=tick(), step:int=skip+1, *, scale:int=1) -> int {
    head + 10*skip + 100*step + 1000*scale
}
pub let selected = python.as_function(combine, inputs: ("head", "step", "scale"))
pub let zero = python.as_function(combine, inputs: [], bind: {"head": 2})
""") as m:
            names = ["head", "step", "scale"]
            chosen = ulang.as_function(m.combine, inputs=names)
            names.clear()
            for fn in (chosen, m.selected):
                self.assertTrue(inspect.isfunction(fn))
                self.assertIs(inspect.unwrap(fn), fn)
                self.assertEqual(fn.__name__, "combine")
                self.assertEqual(fn.__qualname__, m.combine.__qualname__)
                self.assertEqual(fn.__code__.co_varnames, ("head", "step", "scale"))
                self.assertEqual(fn.__code__.co_argcount, 2)
                self.assertEqual(fn.__code__.co_posonlyargcount, 1)
                self.assertEqual(fn.__code__.co_kwonlyargcount, 1)
                self.assertIsNone(fn.__defaults__)
                self.assertIsNone(fn.__kwdefaults__)
                self.assertEqual(fn.__annotations__,
                                 {"head": int, "step": int, "scale": int, "return": int})
                self.assertEqual(str(inspect.signature(fn)),
                                 "(head: int, /, step: int, *, scale: int) -> int")
                with self.assertRaises(TypeError):
                    fn(head=1, step=2, scale=3)
                with self.assertRaises(TypeError):
                    fn(1, 2, 3)
                with self.assertRaises(TypeError):
                    fn(1, scale=3)
                with self.assertRaises(TypeError):
                    fn(1, 2)
            self.assertEqual(m.count, 0)
            self.assertEqual(chosen(1, 4, scale=2), 2411)
            self.assertEqual(chosen(2, step=5, scale=3), 3522)
            self.assertEqual(m.selected(3, 2, scale=1), 1233)
            self.assertEqual(m.zero.__code__.co_varnames, ())
            self.assertEqual(m.zero(), 1542)
            fixed = ulang.as_function(m.combine, inputs=(), bind={"head": 7, "step": 3})
            self.assertEqual(fixed(), 1357)
            self.assertEqual(m.count, 5)
        with self.assertRaises(ulang.RuntimeError):
            chosen(1, 2, scale=3)

    def test_selected_bindings_keep_live_values_and_avoid_helper_collisions(self):
        from collections import UserDict

        class Payload:
            def __repr__(self):
                raise AssertionError("bound values must never be rendered as source")

        def capture(_u_target, _u_target_, /, _u_bound, _u_bound_, *, marker):
            return _u_target, _u_target_, _u_bound, _u_bound_, marker

        payload = Payload()
        ref = weakref.ref(payload)
        bindings = UserDict({"_u_target_": payload, "_u_bound_": ..., "marker": None})
        fn = ulang.as_function(capture, inputs=("_u_target", "_u_bound"), bind=bindings)
        bindings.clear()
        payload.changed = True
        result = fn(7, _u_bound=9)
        self.assertIs(result[1], payload)
        self.assertTrue(result[1].changed)
        self.assertEqual((result[0], *result[2:]), (7, 9, ..., None))
        with self.assertRaises(TypeError):
            fn(1, 2, marker=3)
        del payload, result, fn
        gc.collect()
        self.assertIsNone(ref())

    def test_selection_rejects_ambiguous_inputs_and_malformed_bindings(self):
        def f(x, left=1, right=2, /, amount=3, *, scale=4):
            return x, left, right, amount, scale

        for inputs, bind in (("x", None), ({"x"}, None), (["x", 1], None),
                             (None, {}), (["x"], [("amount", 2)]), (["x"], {3: 1})):
            with self.subTest(inputs=inputs, bind=bind), self.assertRaises(TypeError):
                ulang.as_function(f, inputs=inputs, bind=bind)
        for inputs, bind, error in (
            (["x", "x"], None, "duplicate"), (["x", "y"], None, "unknown"),
            (["x"], {"other": 3}, "unknown"), (["x"], {"x": 3}, "select and bind"),
            (["scale", "x"], None, "declaration order"), ([], None, "required"),
            (["x", "right"], None, "positional-only"), (["x"], {"right": 2}, "positional-only"),
        ):
            with self.subTest(inputs=inputs, bind=bind), self.assertRaisesRegex(ValueError, error):
                ulang.as_function(f, inputs=inputs, bind=bind)
        for callback in (lambda *args: args, lambda **kwargs: kwargs):
            with self.assertRaisesRegex(ValueError, "variadic"):
                ulang.as_function(callback, inputs=[])
        with self.assertRaises(TypeError):
            ulang.as_function(f, ["x"])
        # Omitting positional-only defaults is valid before a named slot.
        amount = ulang.as_function(f, inputs=["amount"], bind={"x": 5, "scale": 7})
        self.assertEqual(amount(9), (5, 1, 2, 9, 7))

        class Duplicate(dict):
            def __iter__(self):
                return iter(("scale", "scale"))

        with self.assertRaisesRegex(ValueError, "duplicate"):
            ulang.as_function(f, inputs=["x"], bind=Duplicate(scale=3))

    def test_selected_callbacks_keep_original_exceptions_and_owner_checks(self):
        error = LookupError("original callback failure")

        def fail(value):
            raise error

        with ulang.compile(COUNTER) as m:
            call = ulang.as_function(m.invoke, inputs=["x"], bind={"f": fail})
            with self.assertRaises(LookupError) as caught:
                call(x=1)
            self.assertIs(caught.exception, error)
            with ThreadPoolExecutor(max_workers=1) as pool:
                with self.assertRaises(ulang.RuntimeError):
                    pool.submit(call, 1).result(timeout=10)
            invalid = ulang.as_function(m.add, inputs=["value"], bind={"factor": "bad"})
            with self.assertRaisesRegex(ulang.RuntimeError, "expected int"):
                invalid(1)
            self.assertEqual(m.total, 0)

    def test_real_parameter_slots_and_variadic_forwarding(self):
        with ulang.compile("""
pub let calls = 0
fn tick() -> int { calls += 1; calls }
pub fn pack(first:int, /, second:int=tick(), third:int=tick(), *items:any,
            factor:int=tick(), marker:any="absent", **config:any) -> any {
    (first, second, third, items, factor, marker, config)
}
""") as m:
            pack = self.adapt(m.pack)
            code = pack.__code__
            self.assertEqual((code.co_argcount, code.co_posonlyargcount, code.co_kwonlyargcount),
                             (3, 1, 2))
            self.assertEqual(code.co_varnames[:7],
                             ("first", "second", "third", "factor", "marker", "items", "config"))
            self.assertTrue(code.co_flags & inspect.CO_VARARGS)
            self.assertTrue(code.co_flags & inspect.CO_VARKEYWORDS)
            self.assertEqual(m.calls, 0)
            self.assertIs(pack.__signature__.parameters["marker"].default, Ellipsis)
            self.assertIsNot(pack.__kwdefaults__["marker"], Ellipsis)
            self.assertEqual(pack(11, third=7, marker=..., first="extra", items=99),
                             (11, 1, 7, [], 2, Ellipsis, {"first": "extra", "items": 99}))
            self.assertEqual(pack(12, 3, 4, 5, 6, factor=0, marker=None, config="yes"),
                             (12, 3, 4, [5, 6], 0, None, {"config": "yes"}))
            self.assertEqual(pack(8), (8, 3, 4, [], 5, "absent", {}))
            self.assertEqual(m.calls, 5)

    def test_positional_and_keyword_only_defaults_observe_earlier_parameters(self):
        with ulang.compile("""
pub let calls = 0
fn tick() -> int { calls += 1; calls }
pub fn sample(x:int, offset:int=tick(), /, size:int=offset+1,
              *, step:int=tick(), label:str) -> any: (x, offset, size, step, label)
""") as m:
            sample = self.adapt(m.sample)
            self.assertEqual(sample(7, size=42, label="a"), (7, 1, 42, 2, "a"))
            self.assertEqual(sample(8, 4, step=20, label="b"), (8, 4, 5, 20, "b"))
            self.assertEqual(sample(9, label="c"), (9, 3, 4, 4, "c"))
            with self.assertRaises(TypeError):
                sample(x=1, label="d")
            with self.assertRaises(TypeError):
                sample(1)
            with self.assertRaises(TypeError):
                sample(1, 2, 3, 4, label="d")
            with self.assertRaises(TypeError):
                sample(1, 2, 3, size=3, label="d")
            self.assertEqual(m.calls, 4)

    def test_reserved_labels_and_helper_collisions(self):
        with ulang.compile("""
pub fn choose(from:int) -> int: from
pub fn positional(from:int, /) -> int: from
pub fn special(__debug__:int) -> int: __debug__
pub fn yield(x:int) -> int: x
pub fn offset(bias:int) -> fn(int)->int: |x| x + bias
pub fn collision(callback:int, _callback:int, _u_target:int, _u_target_:int, _forward:int,
                 args:int, kwargs:int, locals:int, globals:int, __builtins__:int,
                 _missing:int=10) -> [int] {
    [callback, _callback, _u_target, _u_target_, _forward,
     args, kwargs, locals, globals, __builtins__, _missing]
}
""") as m:
            self.assertEqual(self.adapt(m.choose)(**{"from": 42}), 42)
            self.assertEqual(self.adapt(m["yield"])(7), 7)
            self.assertEqual(self.adapt(m.offset(5))(4), 9)
            self.assertEqual(self.adapt(m.collision)(*range(10)), list(range(11)))
            for callback in (m.positional, m.special):
                with self.assertRaisesRegex(ValueError, "Python parameter names"):
                    ulang.as_function(callback)
                with self.assertRaisesRegex(ValueError, "Python parameter names"):
                    ulang.as_function(callback, inputs=[])

    def test_constructor_and_bound_method_signatures(self):
        with ulang.compile("""
pub class Offset {
    let bias = 0
    fn init(value:int) { self.bias = value }
    fn apply(x:int, *, step:int=2) -> int: x * step + self.bias
}
pub enum Status { Busy(int), Done }
""") as m:
            offset = self.adapt(m.Offset)(4)
            apply = self.adapt(offset.apply)
            tuned = ulang.as_function(offset.apply, inputs=["x"], bind={"step": 3})
            self.assertEqual(apply.__code__.co_varnames[:2], ("x", "step"))
            self.assertEqual(apply(5), 14)
            self.assertEqual(tuned(5), 19)
            offset.bias = 7
            self.assertEqual(apply(5, step=3), 22)
            self.assertEqual(tuned(5), 22)
            self.assertIsInstance(self.adapt(m.Busy)(10), m.Status)

    def test_invalid_arguments_and_inspectable_python_functions(self):
        def echo(value=..., *, other=None):
            return value, other

        echo.__name__ = "not a valid Python identifier"
        function = self.adapt(echo)
        self.assertEqual(function(), (Ellipsis, None))
        self.assertEqual(function(None, other=...), (None, Ellipsis))
        with self.assertRaises(TypeError):
            ulang.as_function(42)
        with self.assertRaises(TypeError):
            ulang.as_function(callback=echo)
        refs = weakref.ref(echo), weakref.ref(function)
        del echo, function
        gc.collect()
        self.assertEqual([ref() for ref in refs], [None, None])

    def test_lifetime_thread_affinity_and_exception_identity(self):
        failure = LookupError("original Python failure")

        def fail(_):
            raise failure

        with ulang.compile(COUNTER) as m:
            add = self.adapt(m.add)
            invoke = self.adapt(m.invoke)
            self.assertEqual(invoke(add, 4), 8)
            with self.assertRaises(LookupError) as result:
                invoke(fail, 2)
            self.assertIs(result.exception, failure)
            with ThreadPoolExecutor(max_workers=1) as pool:
                with self.assertRaises(RuntimeError):
                    pool.submit(add, 1).result(timeout=10)
                with self.assertRaises(RuntimeError):
                    pool.submit(ulang.as_function, m.add).result(timeout=10)
            self.assertEqual(m.total, 8)
            self.assertEqual(add(1), 10)
            temporary = self.adapt(m.reset)
            released = weakref.ref(temporary)
            del temporary
            gc.collect()
            self.assertIsNone(released())
        with self.assertRaises(RuntimeError):
            add(1)
        m = ulang.compile(COUNTER)
        add = self.adapt(m.add)
        del m
        gc.collect()
        with self.assertRaises(RuntimeError):
            add(1)


@unittest.skipUnless(SCIENTIFIC, "pass --scientific to exercise ML dependencies")
class ScientificTest(unittest.TestCase):
    def test_dataset_indices_from_numpy_samplers_and_tensor_subsets(self):
        import numpy as np
        import torch
        from torch.utils.data import DataLoader, Subset

        with ulang.compile(DATASET) as m:
            rows = m.Dataset()
            for i in (np.int32(1), np.uint64(1), np.array(1), torch.tensor(1)):
                self.assertEqual(rows[i], 3)
            rows[np.int64(-1)] = 7
            rows[torch.tensor(0, dtype=torch.int32)] = 11
            np.testing.assert_array_equal(np.asarray(rows), [11, 3, 7])
            for invalid in (np.float32(1), torch.tensor(1.5), torch.tensor([1, 2])):
                with self.assertRaises(TypeError):
                    rows[invalid]
            with self.assertRaises(OverflowError):
                rows[np.uint64(1 << 63)]
            loader = DataLoader(rows, batch_size=2, sampler=np.array([2, 0, 1]))
            self.assertEqual([batch.tolist() for batch in loader], [[7, 11], [3]])
            subset = Subset(rows, torch.tensor([1, 2]))
            self.assertEqual(next(iter(DataLoader(subset, batch_size=2))).tolist(), [3, 7])

    def test_tensor_error_keeps_the_pytorch_exception_and_u_source_line(self):
        import torch

        with ulang.compile("pub fn project(x:any, w:any) -> any {\n    x @ w\n}", filename="layers.u") as m:
            with self.assertRaises(RuntimeError) as mismatch:
                m.project(torch.zeros(2, 3), torch.zeros(2, 3))
            self.assertIs(type(mismatch.exception), RuntimeError)
            self.assertTrue(mismatch.exception.__notes__[-1].endswith("layers.u:2"))

    def test_fx_captures_typed_defaults_once_and_keeps_only_tensor_inputs_dynamic(self):
        import torch
        from torch.fx import symbolic_trace

        with ulang.compile("""
pub let calls = 0
fn default_rate() -> float { calls += 1; 2.0 }
pub fn scale(x:any, rate:float=default_rate(), *, bias:float=1.0) -> any: x * rate + bias
""") as m:
            default = symbolic_trace(lambda x: m.scale(x))
            explicit = symbolic_trace(lambda x: m.scale(x, rate=3.0, bias=0.5))
            self.assertEqual(m.calls, 1)
        x = torch.tensor([1., 2.], requires_grad=True)
        for graph, rate, bias in ((default, 2., 1.), (explicit, 3., .5)):
            self.assertEqual(list(inspect.signature(graph.forward).parameters), ["x"])
            actual = graph(x)
            torch.testing.assert_close(actual, x * rate + bias)
            grad, = torch.autograd.grad(actual.sum(), x)
            torch.testing.assert_close(grad, torch.full_like(x, rate))

    def test_fx_captures_selected_inputs_and_gradients_from_both_hosts(self):
        import torch
        from torch.fx import symbolic_trace

        with ulang.compile("""
use python
use torch.fx.symbolic_trace
pub let calls = 0
fn default_rate() -> float { calls += 1; 2.0 }
pub fn scale(x:any, rate:float=default_rate(), *, bias:float=1.0) -> any: x * rate + bias
pub let standard = symbolic_trace(python.as_function(scale, inputs: ["x"]))
pub let tuned = symbolic_trace(python.as_function(scale,
    inputs: ("x",), bind: {"rate": 3.0, "bias": 0.5}))
pub fn gradients(x:any) -> any {
    (standard(x) + tuned(x)).sum().backward()
    x.grad
}
pub fn product(x:any, weight:any) -> any: x * weight
""") as m:
            self.assertEqual(m.calls, 1)
            default = ulang.as_function(m.scale, inputs=("x",))
            tuned = ulang.as_function(m.scale, inputs=["x"], bind={"rate": 3.0, "bias": 0.5})
            self.assertEqual(m.calls, 1)
            graphs = [(m.standard, 2., 1.), (m.tuned, 3., .5),
                      (symbolic_trace(default), 2., 1.), (symbolic_trace(tuned), 3., .5)]
            x = torch.tensor([1., 2.], requires_grad=True)
            torch.testing.assert_close(m.gradients(x), torch.full_like(x, 5.))
            self.assertEqual(m.calls, 2)
            weight = torch.tensor([3., 4.], requires_grad=True)
            multiply = ulang.as_function(m.product, inputs=["x"], bind={"weight": weight})
            product = symbolic_trace(multiply)

        x = torch.tensor([1., 2., 3.], requires_grad=True)
        for graph, rate, bias in graphs:
            graph.graph.lint()
            self.assertEqual([n.target for n in graph.graph.nodes if n.op == "placeholder"], ["x"])
            result = graph(x=x)
            torch.testing.assert_close(result, x * rate + bias)
            grad, = torch.autograd.grad(result.sum(), x)
            torch.testing.assert_close(grad, torch.full_like(x, rate))
        dx, dw = torch.autograd.grad(product(x[:2]).sum(), (x, weight))
        torch.testing.assert_close(dx, torch.tensor([3., 4., 0.]))
        torch.testing.assert_close(dw, x[:2])

    def test_python_optimizer_updates_need_a_live_group_handle(self):
        import torch

        with ulang.compile("""
use python
pub fn halve(group:any) { group["lr"] *= 0.5 }
pub let update = python.callback_raw(halve)
""") as ops:
            weight = torch.nn.Parameter(torch.tensor([2.0]))
            optimizer = torch.optim.SGD([weight], lr=0.5)
            group = optimizer.param_groups[0]
            ops.halve(group)
            self.assertEqual(group["lr"], 0.5)
            ops.update(group)
            self.assertEqual(group["lr"], 0.25)
            weight.square().sum().backward()
            optimizer.step()
            torch.testing.assert_close(weight, torch.tensor([1.0]))

    def test_fx_traces_a_two_input_u_function_and_differentiates_after_close(self):
        import torch
        from torch.fx import symbolic_trace

        with ulang.compile("""
pub fn project(features:any, weight:any) -> any: ((features @ weight) ** 2).sum(dim: -1)
""") as model:
            project = ulang.as_function(model.project)
            traced = symbolic_trace(project)
            traced.graph.lint()
            self.assertEqual([node.target for node in traced.graph.nodes if node.op == "placeholder"],
                             ["features", "weight"])
            self.assertEqual(list(inspect.signature(traced.forward).parameters), ["features", "weight"])
            inputs = torch.tensor([[1., 2., -2.], [2., 1., 1.]], requires_grad=True)
            weights = torch.tensor([[1., 2.], [-2., 3.], [0., -1.]], requires_grad=True)
            torch.testing.assert_close(project(inputs, weights), traced(inputs, weights))

        # The graph must have captured tensor operations, not a callback into U.
        for x in (inputs, inputs[:1]):
            actual = traced(features=x, weight=weights)
            projection = x @ weights
            torch.testing.assert_close(actual, projection.square().sum(dim=-1))
            dx, dw = torch.autograd.grad(actual.sum(), (x, weights))
            torch.testing.assert_close(dx, 2 * projection @ weights.T)
            torch.testing.assert_close(dw, 2 * x.T @ projection)

    def test_typed_samples_identify_numpy_scalars_and_preserve_tensor_identity(self):
        import numpy as np
        import torch

        with ulang.compile("""
use torch
pub fn scalar(value: float) -> float: value
pub fn labels(batch: [(str, int)]) -> int: len(batch)
pub fn merge(batch: [(str, torch.Tensor)]) -> torch.Tensor: batch[0][1] + batch[1][1]
""") as model:
            with self.assertRaisesRegex(RuntimeError, "value: expected float, found numpy.float32"):
                model.scalar(np.float32(3))
            self.assertEqual(model.scalar(np.float64(3)), 3.0)
            row = ("first", 1)
            with self.assertRaises(RuntimeError) as error:
                model.labels([row, row, ("second", np.int32(2))])
            self.assertIn("batch[2][1]: expected int, found numpy.int32", str(error.exception))
            sample = torch.tensor([2., 3.], requires_grad=True)
            repeated = ("first", sample)
            model.merge([repeated, repeated]).sum().backward()
            self.assertEqual(sample.grad.tolist(), [2., 2.])

    def test_copying_u_records_preserves_live_tensors_and_gradient_history(self):
        import torch

        with ulang.compile("""
pub class Batch {
    let features: any = ()
    let steps: [int] = []
}
fn prepare(batch: Batch) -> Batch {
    batch.steps.push(2)
    batch
}
pub fn stage(source: any) -> (Batch, Batch) {
    let batches: Dict<str,Batch> = {}
    batches.update(source)
    let stored = batches["train"]
    stored.steps.push(1)
    (stored, prepare(stored))
}
""") as model:
            x = torch.tensor([2., 3.], requires_grad=True)
            record = model.Batch()
            record.features = x.square()
            source = {"train": record}
            stored, prepared = model.stage(source)
            self.assertIs(source["train"], record)
            self.assertEqual((record.steps, stored.steps, prepared.steps), ([], [1], [1, 2]))
            self.assertIs(stored.features, record.features)
            self.assertIs(prepared.features, record.features)
            prepared.features.sum().backward()
            torch.testing.assert_close(x.grad, 2 * x)

    def test_numpy_view_and_scipy_callback(self):
        import numpy as np
        from scipy.optimize import curve_fit
        with ulang.compile("""
use numpy as np
pub fn window(x: np.ndarray) -> np.ndarray: x[1:, ..., ::2]
pub fn affine(x:any, slope: float, bias: float) -> any: x*slope+bias
""") as model:
            data = np.arange(20, dtype=np.float32).reshape(5, 4)
            view = model.window(data)
            self.assertTrue(np.shares_memory(view, data))
            np.testing.assert_array_equal(view, data[1:, ::2])
            x = np.linspace(0, 2, 20)
            coefficients, _ = curve_fit(model.affine, x, 3*x - 4)
            np.testing.assert_allclose(coefficients, [3., -4.], rtol=1e-7, atol=1e-7)

    def test_imported_host_types_preserve_subclasses_aliases_and_gradient_flow(self):
        import numpy as np
        import torch

        with ulang.compile("""
use torch
use torch.Tensor as T
use torch.nn as nn
use numpy as np
pub fn identity(x: T) -> torch.Tensor: x
pub fn parameter(x: nn.Parameter) -> T: x
pub fn array(x: np.ndarray) -> np.ndarray: x
pub fn misdeclared(x: any) -> torch.Tensor: x
pub fn energy(x: torch.Tensor) -> torch.Tensor: (x ** 2).sum()
""") as model:
            w = torch.nn.Parameter(torch.tensor([2.0, 3.0]))
            self.assertIs(model.identity(w), w)
            self.assertIs(model.parameter(w), w)
            model.energy(w).backward()
            self.assertEqual(w.grad.tolist(), [4.0, 6.0])
            native = np.arange(5)
            self.assertIs(model.array(native), native)
            for function, argument, label in [
                (model.parameter, w.detach(), "nn.Parameter"),
                (model.identity, native, "T"),
                (model.array, w, "np.ndarray"),
                (model.misdeclared, native, "torch.Tensor"),
                (model.energy, 5, "torch.Tensor"),
            ]:
                with self.subTest(label=label), self.assertRaises((RuntimeError, TypeError)) as error:
                    function(argument)
                self.assertIn("expected " + label, str(error.exception))
            self.assertIs(model.identity(w), w)

    def test_shape_patterns_and_native_class_lookup_from_scientific_scalars(self):
        import numpy as np
        import torch
        with ulang.compile("""
use numpy as np
use torch
let labels = ["green", "red", "blue"]
pub fn top(scores: torch.Tensor) -> str: labels[scores.argmax()]
pub fn best(scores: np.ndarray) -> str: labels[np.argmax(scores)]
pub fn tail(i: np.int64) -> [str]: labels[i:]
pub fn dimensions(x: torch.Tensor) -> (int, [int], int) {
    let batch, ...spatial, width = x.shape
    (batch, spatial, width)
}
pub fn progression(n: np.int64) -> [int]: collect(range(n))
""") as model:
            self.assertEqual(model.top(torch.tensor([0.2, 0.9, 0.1])), "red")
            self.assertEqual(model.best(np.array([0., 0., 4.])), "blue")
            self.assertEqual(model.tail(np.int64(-2)), ["red", "blue"])
            self.assertEqual(model.progression(np.int64(4)), [0, 1, 2, 3])
            for shape in [(7, 5), (1, 0, 6), (2, 3, 4, 8)]:
                self.assertEqual(model.dimensions(torch.empty(shape)),
                                 (shape[0], list(shape[1:-1]), shape[-1]))
            with self.assertRaisesRegex(RuntimeError, "values"):
                model.dimensions(torch.empty(3))
            with self.assertRaises((RuntimeError, TypeError)):
                model.tail(np.float64(1.5))

    def test_tensor_comparison_chain_preserves_final_mask_and_rejects_ambiguous_truth(self):
        import torch
        with ulang.compile("""
use torch
pub fn mask(b: int, x: torch.Tensor) -> any: 0 <= b < x
pub fn ambiguous(x: torch.Tensor) -> any: 0 <= x < 3
""") as model:
            xs = torch.tensor([1, 2, 3])
            torch.testing.assert_close(model.mask(1, xs), xs > 1)
            self.assertIs(model.mask(-1, xs), False)
            with self.assertRaisesRegex(RuntimeError, "ambiguous"):
                model.ambiguous(xs)

    def test_formatting_tensor_metrics(self):
        import torch
        with ulang.compile("""
pub fn report(x: any) -> str: f"mean={x.mean():.4f} count={x.numel():05d}"
""") as model:
            tensor = torch.tensor([2., 2.5, 3.], requires_grad=True)
            self.assertEqual(model.report(tensor), "mean=2.5000 count=00003")
            self.assertTrue(tensor.requires_grad)
            self.assertIsNone(tensor.grad)

    def test_torch_training_keeps_gradient_graph_and_tensor_identity(self):
        import torch
        torch.set_num_threads(1)
        with ulang.compile("""
use torch
pub fn loss(x: torch.Tensor, w: torch.Tensor, target: torch.Tensor) -> torch.Tensor: ((x @ w - target) ** 2).mean()
pub fn evaluate(x: torch.Tensor, w: torch.Tensor) -> torch.Tensor {
    let prediction: any=()
    with torch.no_grad() { prediction=x @ w }
    prediction
}
pub fn passthrough(tensor: torch.Tensor) -> torch.Tensor: tensor
""") as model:
            x = torch.tensor([[1.,0.], [0.,1.], [1.,1.], [1.,-1.]])
            target = torch.tensor([2., -3., -1., 5.])
            w = torch.zeros(2, requires_grad=True)
            self.assertIs(model.passthrough(w), w)
            initial = model.loss(x, w, target).item()
            for _ in range(40):
                loss = model.loss(x, w, target)
                self.assertTrue(loss.requires_grad)
                loss.backward()
                with torch.no_grad():
                    w -= 0.2 * w.grad
                    w.grad = None
            prediction = model.evaluate(x, w)
            self.assertFalse(prediction.requires_grad)
            self.assertTrue(torch.is_grad_enabled())
            self.assertLess(model.loss(x, w, target).item(), initial * 1e-8)
            torch.testing.assert_close(prediction, target, rtol=1e-5, atol=1e-5)


class LazyAdapterTest(unittest.TestCase):
    def setUp(self):
        self.m = self.enterContext(ulang.compile("""
pub fn mapped(op: any, items: any) -> Iterator<any>: map(op, items)
pub fn pairs(op: any, a: any, b: any) -> Iterator<any>: map(op, a, b)
pub fn triples(op: any, a: any, b: any, c: any) -> Iterator<any>: map(op, a, b, c, strict: true)
pub fn selected(test: any, items: any) -> Iterator<any>: filter(test, items)
pub fn truthy(items: any) -> Iterator<any>: filter((), items)
pub fn until(read: any, stop: any) -> Iterator<any>: iter(read, stop)
pub fn pull(source: any) -> any: next(source)
pub fn take(source: any, fallback: any) -> any: next(source, fallback)
pub fn eager(source: any, fallback: any) -> any: next(source, fallback())
"""))

    def test_python_iterables_open_once_and_pull_only_required_rows(self):
        events = []

        class Rows:
            def __iter__(self):
                events.append("opened")
                return iter([None, 1, 2, 3])

        def visit(item):
            events.append(item)
            return item

        source = self.m.mapped(visit, Rows())
        self.assertIs(iter(source), source)
        self.assertEqual(events, ["opened"])
        self.assertIsNone(self.m.take(source, 99))
        selected = self.m.selected(lambda x: x % 2 == 0, source)
        self.assertEqual(events, ["opened", None])
        self.assertEqual(next(selected), 2)
        self.assertEqual(events, ["opened", None, 1, 2])
        self.assertEqual(self.m.pull(source), 3)
        self.assertEqual(list(selected), [])
        self.assertEqual(events, ["opened", None, 1, 2, 3])

    def test_shared_input_cursor_and_python_consumers_observe_one_position(self):
        from itertools import islice

        consecutive = iter(range(7))
        pairs = self.m.pairs(lambda a, b: (a, b), consecutive, consecutive)
        self.assertEqual(list(islice(pairs, 1)), [(0, 1)])
        self.assertEqual(self.m.pull(pairs), (2, 3))
        self.assertEqual(list(map(sum, pairs)), [9])
        self.assertEqual(list(consecutive), [])
        self.assertIsNone(next(pairs, None))

    def test_strict_map_matches_python_mismatch_probes_and_retries(self):
        def total(*items):
            return sum(items)

        for data in (([1, 2, 3], [10], [100, 200, 300]),
                     ([1, 2, 3], [10, 20, 30], [100]),
                     ([1], [10], [100, 200, 300])):
            with self.subTest(data=data):
                sources = [iter(seq) for seq in data]
                references = [iter(seq) for seq in data]
                actual = self.m.triples(total, *sources)
                if sys.version_info >= (3, 14):
                    expected = map(total, *references, strict=True)
                else:
                    expected = map(sum, zip(*references, strict=True))
                self.assertEqual(next(actual), next(expected))
                for _ in range(2):
                    with self.assertRaises(ValueError) as reference:
                        next(expected)
                    with self.assertRaises(RuntimeError) as caught:
                        next(actual)
                    message = str(reference.exception).replace("zip()", "map()")
                    self.assertIn(message, str(caught.exception))
                self.assertEqual(list(map(list, sources)), list(map(list, references)))

    def test_filter_uses_truthiness_once_and_returns_the_original_item(self):
        values = [None, False, 0, 0.0, "", [], {}, (), -1, "x", [0], {"x": 0}, (0,)]
        expected = list(filter(None, values))
        self.assertEqual(list(self.m.truthy(iter(values))), expected)
        self.assertEqual(list(self.m.selected(None, iter(values))), expected)
        calls = []

        class Decision:
            def __init__(self, item):
                self.item = item

            def __bool__(self):
                calls.append(self.item)
                return self.item is keep

        keep = object()
        rows = [object(), keep, object()]
        chosen = self.m.selected(Decision, iter(rows))
        self.assertIs(next(chosen), keep)
        self.assertEqual(calls, rows[:2])
        self.assertEqual(list(chosen), [])
        self.assertEqual(calls, rows)

    def test_next_uses_the_type_slot_and_evaluates_the_default_before_pulling(self):
        events = []
        marker = object()

        class Cursor:
            def __iter__(self):
                raise AssertionError("next should not reopen a cursor")

            def __next__(self):
                events.append("pull")
                return next(data)

        def fallback():
            events.append("fallback")
            return marker

        data = iter([None, 7])
        cursor = Cursor()
        cursor.__next__ = self.fail
        self.assertIsNone(self.m.eager(cursor, fallback))
        self.assertEqual(events, ["fallback", "pull"])
        self.assertEqual(self.m.pull(cursor), 7)
        self.assertIs(self.m.take(cursor, marker), marker)
        with self.assertRaisesRegex(ulang.RuntimeError, "next: iterator is exhausted"):
            self.m.pull(cursor)
        with self.assertRaisesRegex(ulang.RuntimeError, "[Ii]terator"):
            self.m.take(range(3), marker)

    def test_sentinel_comparison_order_truth_and_identity_match_python(self):
        def exercise(factory):
            events = []

            class Decision:
                def __bool__(self):
                    events.append("truth")
                    return False

            class Marker:
                def __init__(self, name):
                    self.name = name

                def __eq__(self, other):
                    events.append((self.name, other.name))
                    return Decision()

            class Child(Marker):
                pass

            stop = Marker("stop")
            source = iter([Marker("row"), Child("child"), stop, Marker("after")])
            cursor = factory(source.__next__, stop)
            self.assertEqual(events, [])
            self.assertEqual(next(cursor).name, "row")
            self.assertEqual(next(cursor).name, "child")
            self.assertIsNone(next(cursor, None))
            self.assertIsNone(next(cursor, None))
            self.assertEqual(next(source).name, "after")
            return events

        self.assertEqual(exercise(self.m.until), exercise(iter))

    def test_empty_python_containers_from_sentinel_equality_are_false(self):
        class Stop:
            def __eq__(self, item):
                return result

        for result in ([], {}, ()):
            with self.subTest(result=result):
                stop = Stop()
                inputs = [3, 4, stop, 5]
                expected = list(iter(iter(inputs).__next__, stop))
                actual = list(self.m.until(iter(inputs).__next__, stop))
                self.assertEqual(actual, expected)

    def test_supplier_stop_iteration_is_terminal_even_for_subclasses(self):
        class Finished(StopIteration):
            pass

        for error in (StopIteration(9), Finished(8)):
            calls = []

            def read():
                calls.append(1)
                raise error

            rows = self.m.until(read, "done")
            self.assertEqual(self.m.take(rows, 42), 42)
            self.assertEqual(list(rows), [])
            self.assertEqual(calls, [1])

    def test_failed_callbacks_can_retry_and_cannot_silently_end_a_stream(self):
        class Finished(StopIteration):
            pass

        def adapter(kind, error):
            def visit(value):
                if value == 1:
                    raise error
                return value

            class Stop:
                def __eq__(self, other):
                    return visit(other) == 3

            source = iter([1, 2, 3])
            if kind == "map":
                return self.m.mapped(visit, source)
            if kind == "filter":
                return self.m.selected(visit, source)
            return self.m.until(source.__next__, Stop())

        for kind in ("map", "filter", "equality"):
            for error in (LookupError("bad row"), StopIteration(7), Finished(8)):
                with self.subTest(kind=kind, error=error):
                    # A U next call must preserve the error even with a fallback.
                    direct = adapter(kind, error)
                    with self.assertRaises(type(error)) as caught:
                        self.m.take(direct, 42)
                    self.assertIs(caught.exception, error)
                    self.assertEqual(next(direct), 2)

                    # Across Python's iterator slot an unwrapped StopIteration
                    # would silently truncate a list, batch or for-loop.
                    wrapped = adapter(kind, error)
                    if isinstance(error, StopIteration):
                        with self.assertRaisesRegex(
                            ulang.RuntimeError, "raised StopIteration"
                        ) as caught:
                            next(wrapped, 42)
                        self.assertIs(caught.exception.__cause__, error)
                    else:
                        with self.assertRaises(type(error)) as caught:
                            next(wrapped, 42)
                        self.assertIs(caught.exception, error)
                    self.assertEqual(next(wrapped), 2)

    def test_supplier_and_source_errors_keep_identity_and_can_retry(self):
        failure = OSError("missing shard")

        class Source:
            def __init__(self):
                self.values = iter([failure, 7])

            def __iter__(self):
                return self

            def __next__(self):
                value = next(self.values)
                if value is failure:
                    raise failure
                return value

        for rows in (self.m.mapped(int, Source()), self.m.truthy(Source()),
                     self.m.until(Source().__next__, 0)):
            with self.assertRaises(OSError) as caught:
                next(rows, 42)
            self.assertIs(caught.exception, failure)
            self.assertEqual(next(rows), 7)
            self.assertEqual(list(rows), [])

    def test_recursive_pull_is_rejected_without_poisoning_the_outer_cursor(self):
        def nested(value):
            with self.assertRaisesRegex(RuntimeError, "already advancing"):
                next(rows)
            return value

        rows = self.m.mapped(nested, iter([3, 4]))
        self.assertEqual(list(rows), [3, 4])

    @unittest.skipUnless(SCIENTIFIC, "pass --scientific to exercise ML dependencies")
    def test_filtered_cpu_batches_keep_tensor_identity_and_autograd(self):
        import torch
        from torch.utils.data import DataLoader

        x = torch.arange(15, dtype=torch.float64).reshape(5, 3)
        w = torch.tensor([0.5, -1.0, 2.0], dtype=x.dtype, requires_grad=True)
        seen = []

        def batches():
            for batch in DataLoader(x, batch_size=2):
                seen.append(batch.requires_grad_())
                yield batch
                yield batch[:0]

        with ulang.compile("""
pub fn project(batches: any, w: any) -> Iterator<any> {
    let valid = filter(|batch: any| len(batch) > 0, batches)
    map(|batch: any| (batch, batch @ w), valid)
}
""") as model:
            rows = model.project(batches(), w)
            self.assertEqual(seen, [])
            scores = []
            for i, (batch, score) in enumerate(rows):
                self.assertEqual(len(seen), i + 1)
                self.assertIs(batch, seen[i])
                scores.append(score)
            self.assertEqual([len(batch) for batch in seen], [2, 2, 1])
            actual = torch.cat(scores)
            expected = torch.cat([batch @ w for batch in seen])
            torch.testing.assert_close(actual, expected, rtol=0, atol=0)
            gradients = torch.autograd.grad(actual.square().sum(), (w, *seen))
            reference = torch.autograd.grad(expected.square().sum(), (w, *seen))
            for left, right in zip(gradients, reference, strict=True):
                torch.testing.assert_close(left, right, rtol=0, atol=0)


class GeneratorFunctionTest(unittest.TestCase):
    windows = Path(__file__).resolve().parents[1] / "examples/python-host/windows.u"

    def test_packed_windows_match_a_flat_reference_without_reading_ahead(self):
        documents = [[0, 1], [], [2, 3, 4], [5]]
        seen = []

        def source():
            for i, document in enumerate(documents):
                seen.append(i)
                yield document

        with ulang.load(self.windows) as m:
            signature = inspect.signature(m.pack)
            self.assertEqual(signature.parameters["documents"].annotation, "Iterator<[int]>")
            self.assertIs(signature.parameters["pad"].default, Ellipsis)
            self.assertEqual(signature.return_annotation, "Iterator<([int], [bool])>")
            windows = m.pack(source(), width=4)
            self.assertEqual(seen, [])
            self.assertIs(iter(windows), windows)
            first = next(windows)
            self.assertEqual(seen, [0, 1, 2])
            self.assertEqual(list(windows), [([4, 5, 0, 0], [True, True, False, False])])
            self.assertEqual(seen, [0, 1, 2, 3])
            self.assertEqual(first, ([0, 1, 2, 3], [True] * 4))
            self.assertEqual(list(m.pack(iter([[], []]), 4)), [])

            flat = [token for document in documents for token in document]
            for width in range(1, len(flat) + 3):
                with self.subTest(width=width):
                    expected = []
                    for i in range(0, len(flat), width):
                        row = flat[i:i + width]
                        padding = width - len(row)
                        mask = [True] * len(row) + [False] * padding
                        expected.append((row + [-1] * padding, mask))
                    self.assertEqual(list(m.pack(iter(documents), width, pad=-1)), expected)

    def test_packed_windows_close_on_invalid_input_or_a_host_failure(self):
        failure = LookupError("missing document")

        def source():
            yield [1, 2, 3]
            raise failure

        with ulang.load(self.windows) as m:
            invalid = m.pack(iter([]), 0)
            with self.assertRaisesRegex(ulang.RuntimeError, "width must be positive"):
                next(invalid)
            self.assertEqual(list(invalid), [])
            documents = iter([[1, 2], ["wrong"], [3, 4]])
            bad = m.pack(documents, 2)
            self.assertEqual(next(bad), ([1, 2], [True, True]))
            with self.assertRaisesRegex(ulang.RuntimeError, "expected int"):
                next(bad)
            self.assertEqual(list(bad), [])
            self.assertEqual(next(documents), [3, 4])
            partial = m.pack(source(), 2)
            self.assertEqual(next(partial), ([1, 2], [True, True]))
            with self.assertRaises(LookupError) as caught:
                next(partial)
            self.assertIs(caught.exception, failure)
            self.assertEqual(list(partial), [])

    def test_an_escaping_stop_iteration_does_not_silently_drop_rows(self):
        class EndOfPage(StopIteration):
            pass

        with ulang.compile("""
pub fn* indirect(fetch: any) -> Iterator<int> {
    yield 1
    yield fetch()
    yield 3
}
pub fn expr(fetch: any) -> Iterator<int> {
    (fetch() for i in range(3))
}
pub fn direct(fetch: any) -> any: fetch()
pub fn* relay(source: Iterator<int>) -> Iterator<int> {
    yield from source
    yield 42
}
""") as m:
            for exc in (StopIteration("empty"), EndOfPage("end of page")):
                def fetch():
                    raise exc

                for stream in (m.indirect(fetch), m.expr(fetch)):
                    with self.assertRaisesRegex(ulang.RuntimeError, "raised StopIteration") as caught:
                        list(stream)
                    self.assertIs(caught.exception.__cause__, exc)
                    self.assertIsNotNone(exc.__traceback__)
                    self.assertEqual(list(stream), [])
                with self.assertRaises(type(exc)) as caught:
                    m.direct(fetch)
                self.assertIs(caught.exception, exc)
            self.assertEqual(list(m.relay(iter([1, 2]))), [1, 2, 42])

    def test_python_iterator_slots_checked_at_binding_without_consumption(self):
        calls = []

        class Iterable:
            def __iter__(self):
                calls.append("open")
                return iter([4])

        class Cursor:
            def __iter__(self):
                raise AssertionError("binding must not call iter")

            def __next__(self):
                calls.append("pull")
                return 7

        with ulang.compile("""
pub fn* page(source: Iterator<int>) -> Iterator<int> {
    yield 0
    yield from source
}
pub fn expose(x: any) -> Iterator<int>: x
""") as m:
            shadowed = Iterable()
            shadowed.__next__ = lambda: 5
            for bad in (object(), 2**100, [], Iterable(), shadowed):
                for function in (m.page, m.expose):
                    with self.assertRaisesRegex(ulang.RuntimeError, r"expected Iterator<int>"):
                        function(bad)
            source = Cursor()
            stream = m.page(source)
            self.assertEqual(next(stream), 0)
            self.assertEqual(calls, [])
            self.assertEqual(next(stream), 7)
            self.assertEqual(calls, ["pull"])
            self.assertEqual(list(m.page(iter(Iterable()))), [0, 4])
            self.assertEqual(calls, ["pull", "open"])

    def test_python_source_cannot_recursively_advance_its_own_window(self):
        def source():
            yield [1]
            with self.assertRaisesRegex(ulang.RuntimeError, "already advancing"):
                next(windows)
            yield [2]

        with ulang.load(self.windows) as m:
            windows = m.pack(source(), 1)
            self.assertEqual(list(windows), [([1], [True]), ([2], [True])])

    def test_suspended_arguments_survive_until_completion_and_close_invalidates_handles(self):
        class Item:
            pass

        with ulang.compile("""
pub let calls = 0
fn stamp() -> int { calls += 1; calls }
pub fn* hold(item: any, n: int = stamp()) -> Iterator<any> {
    calls += 10
    yield
    yield from [item, n]
}
pub fn* relay(source: Iterator<any>) -> Iterator<any> {
    yield from source
}
""") as m:
            item = Item()
            ref = weakref.ref(item)
            source = m.hold(item)
            stream = m.relay(source)
            self.assertEqual(m.calls, 1)
            del item
            self.assertIsNone(next(stream))
            self.assertEqual(m.calls, 11)
            gc.collect()
            self.assertIsNotNone(ref())
            self.assertIs(next(source), ref())
            self.assertEqual(next(stream), 1)
            with self.assertRaises(StopIteration):
                next(stream)
            with self.assertRaises(StopIteration):
                next(source)
            gc.collect()
            self.assertIsNone(ref())
            item = Item()
            abandoned = weakref.ref(item)
            pending = m.hold(item)
            del item
            self.assertIsNone(next(pending))
        gc.collect()
        self.assertIsNone(abandoned())
        with self.assertRaises(ulang.RuntimeError):
            next(pending)

    @unittest.skipUnless(SCIENTIFIC, "pass --scientific to exercise ML dependencies")
    def test_packed_windows_form_integer_tensors_and_boolean_padding_masks(self):
        import torch

        with ulang.load(self.windows) as m:
            ids, masks = zip(*m.pack(iter([[0, 1], [], [2, 3, 4], [5]]), 4))
        tokens = torch.tensor(ids)
        keep = torch.tensor(masks)
        self.assertEqual(tokens.shape, (2, 4))
        self.assertEqual(tokens.dtype, torch.int64)
        self.assertEqual(keep.dtype, torch.bool)
        self.assertFalse(tokens.requires_grad or keep.requires_grad)
        self.assertEqual(tokens[keep].tolist(), list(range(6)))
        self.assertEqual(tokens[~keep].tolist(), [0, 0])


if __name__ == "__main__":
    unittest.main(verbosity=2)
