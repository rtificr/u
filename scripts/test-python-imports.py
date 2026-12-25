"""Test opt-in U imports against an installed wheel, optionally with CPU PyTorch."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import chdir
import gc
import importlib
import inspect
from pathlib import Path
import sys
import tempfile
from types import ModuleType
import unittest
import weakref

import ulang


SCIENTIFIC = "--scientific" in sys.argv
if SCIENTIFIC:
    sys.argv.remove("--scientific")

NAME = "_ulang_scoped_model"
SIBLING = "_ulang_scoped_sibling"
SOURCE = """
use helper
pub let value = 0
pub fn increment(x: int) -> int {
    value += helper.double(x)
    value
}
pub fn close() -> int: 7
pub let __name__ = "in U"
pub let __path__ = 12
pub let __ulang__ = 15
"""


class ImportTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="U imports ñ ")
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.path = self.root / "local.u"
        self.path.write_text(SOURCE, encoding="utf-8")
        self.helper = self.root / "helper.u"
        self.helper.write_text("pub fn double(x: int) -> int: 2*x", encoding="utf-8")
        self.sources = {NAME: self.path}
        self.assertNotIn(NAME, sys.modules)
        self.assertNotIn(SIBLING, sys.modules)
        self.addCleanup(sys.modules.pop, NAME, None)
        self.addCleanup(sys.modules.pop, SIBLING, None)

    def test_import_from_live_state_and_metadata(self):
        before = (list(sys.meta_path), list(sys.path), list(sys.argv), Path.cwd())
        with ulang.imports(self.sources):
            self.assertNotIn(NAME, sys.modules)
            import _ulang_scoped_model as model
            from _ulang_scoped_model import increment, value

            self.assertIsInstance(model, ModuleType)
            self.assertIs(importlib.import_module(NAME), model)
            self.assertIsInstance(model.__ulang__, ulang.Module)
            self.assertEqual(model.__name__, NAME)
            self.assertEqual(Path(model.__file__), self.path)
            self.assertFalse(hasattr(model, "__path__"))
            self.assertEqual(model.__ulang__["__name__"], "in U")
            self.assertEqual(model.__ulang__["__ulang__"], 15)
            self.assertEqual(model.__ulang__["__path__"], 12)
            self.assertEqual(model.close(), 7)
            self.assertEqual(model.__all__, ("value", "increment", "close"))
            self.assertLessEqual(set(model.__all__), set(dir(model)))
            self.assertIs(model.increment, increment)
            self.assertEqual(inspect.signature(increment).return_annotation, int)
            self.assertEqual(increment(21), 42)
            self.assertEqual(model.value, 42)
            self.assertEqual(value, 0)
            with self.assertRaises(AttributeError):
                model.value = 7
            with self.assertRaises(AttributeError):
                model.__ulang__ = None
            with self.assertRaises(AttributeError):
                del model.__ulang__
            namespace = {}
            exec("from _ulang_scoped_model import *", namespace)
            self.assertEqual(namespace["value"], 42)
            self.assertNotIn("__path__", namespace)
            self.assertEqual((sys.path, sys.argv, Path.cwd()), before[1:])
        self.assertEqual((sys.meta_path, sys.path, sys.argv, Path.cwd()), before)
        self.assertNotIn(NAME, sys.modules)
        self.assertEqual(increment(1), 44)
        self.assertEqual(set(self.root.iterdir()), {self.path, self.helper})
        model.__ulang__.close()
        with self.assertRaises(ulang.RuntimeError):
            increment(1)

    def test_relative_mapping_is_anchored_once_and_loaded_lazily(self):
        later = self.root / "later.u"
        saved = Path.cwd()
        with chdir(self.root), ulang.imports({NAME: later.name}):
            later.write_text(SOURCE, encoding="utf-8")
            with chdir(saved):
                model = importlib.import_module(NAME)
                self.assertEqual(model.increment(21), 42)
                self.assertEqual(Path(model.__file__), later.resolve())

    def test_reload_swaps_only_after_success(self):
        with ulang.imports(self.sources):
            model = importlib.import_module(NAME)
            previous = model.__ulang__
            old = model.increment
            self.assertEqual(old(5), 10)
            for failure, source in [
                (ulang.CompileError, 'pub let value: int = "wrong"'),
                (ulang.RuntimeError, "let zero = 0\npub let bad = 1/zero"),
                (ValueError, 'use builtins\nbuiltins.int("bad")'),
            ]:
                self.path.write_text(source, encoding="utf-8")
                with self.assertRaises(failure):
                    importlib.reload(model)
                self.assertIs(previous, model.__ulang__)
                self.assertIs(old, model.increment)
                self.assertEqual(model.value, 10)
            self.path.write_text("pub fn answer() -> int: 42", encoding="utf-8")
            self.assertIs(importlib.reload(model), model)
            self.assertIsNot(model.__ulang__, previous)
            self.assertEqual(model.__all__, ("answer",))
            self.assertFalse(hasattr(model, "increment"))
            self.assertEqual(model.answer(), 42)
            self.assertEqual(old(2), 14)
        previous.close()
        with self.assertRaises(ulang.RuntimeError):
            old(2)
        self.assertEqual(model.answer(), 42)

    def test_reject_invalid_names_files_and_prior_bindings(self):
        before = list(sys.meta_path)
        for name in ["", "a.b", "x+y", "import", "name ", "a/b", "K", 7]:
            with self.subTest(name=name), self.assertRaises(ValueError):
                with ulang.imports({name: self.path}):
                    self.fail("invalid mapping reached its body")
        with self.assertRaises(ValueError), ulang.imports({NAME: "data.txt"}):
            self.fail("invalid file extension")
        with self.assertRaises(TypeError), ulang.imports([self.path]):
            self.fail("invalid mapping")
        with self.assertRaises(ImportError), ulang.imports({NAME: self.path, "sys": self.path}):
            self.fail("existing module may not be replaced")
        self.assertEqual(sys.meta_path, before)
        self.assertNotIn(NAME, sys.modules)
        sys.modules[NAME] = None
        with self.assertRaises(ImportError), ulang.imports(self.sources):
            self.fail("blocked module may not be replaced")
        self.assertIsNone(sys.modules[NAME])

    def test_python_loader_has_priority_and_is_never_owned(self):
        # A standard Python file on the search path wins over the explicit map.
        path = self.root / f"{NAME}.py"
        path.write_text("answer = 12", encoding="utf-8")
        sys.path.insert(0, str(self.root))
        try:
            with ulang.imports({NAME: self.root / "missing.u"}):
                module = importlib.import_module(NAME)
                self.assertEqual(module.answer, 12)
                self.assertFalse(hasattr(module, "__ulang__"))
            self.assertIs(sys.modules[NAME], module)
        finally:
            sys.path.remove(str(self.root))
            sys.path_importer_cache.pop(str(self.root), None)

    def test_unrelated_replacement_and_reload_are_left_alone(self):
        replacement = ModuleType(NAME)
        with ulang.imports(self.sources):
            model = importlib.import_module(NAME)
            sys.modules[NAME] = replacement
            with self.assertRaises(ModuleNotFoundError):
                importlib.reload(replacement)
            with self.assertRaises(ImportError):
                model.__loader__.exec_module(replacement)
            self.assertFalse(hasattr(replacement, "__ulang__"))
        self.assertIs(sys.modules[NAME], replacement)
        self.assertEqual(model.increment(21), 42)

    def test_explicit_reimport_and_replacement_of_the_hook_list(self):
        original = sys.meta_path
        before = list(original)
        self.addCleanup(setattr, sys, "meta_path", original)
        with ulang.imports(self.sources):
            first = importlib.import_module(NAME)
            del sys.modules[NAME]
            second = importlib.import_module(NAME)
            self.assertIsNot(first, second)
            sys.modules[NAME] = first
            sys.meta_path = list(original)
        self.assertNotIn(NAME, sys.modules)
        self.assertEqual(original, before)
        self.assertEqual(sys.meta_path, before)
        self.assertEqual(first.increment(21), 42)
        self.assertEqual(second.value, 0)

    def test_nested_contexts_failures_and_cleanup(self):
        before = list(sys.meta_path)
        with self.assertRaisesRegex(ValueError, "from body"):
            with ulang.imports(self.sources):
                with self.assertRaises(ImportError), ulang.imports(self.sources):
                    self.fail("duplicate mapping was allowed")
                with ulang.imports({SIBLING: self.path}):
                    sibling = importlib.import_module(SIBLING)
                    model = importlib.import_module(NAME)
                    self.assertEqual(sibling.increment(21), 42)
                    self.assertEqual(model.value, 0)
                self.assertNotIn(SIBLING, sys.modules)
                self.assertIs(sys.modules[NAME], model)
                raise ValueError("from body")
        self.assertNotIn(NAME, sys.modules)
        self.assertEqual(sys.meta_path, before)
        self.assertEqual(sibling.value, 42)
        self.assertEqual(model.value, 0)

    def test_failed_import_leaves_no_entries_and_owner_is_collectable(self):
        self.path.write_text("pub let value =", encoding="utf-8")
        before = list(sys.meta_path)
        with self.assertRaises(ulang.CompileError), ulang.imports(self.sources):
            importlib.import_module(NAME)
        self.assertEqual(sys.meta_path, before)
        self.assertNotIn(NAME, sys.modules)
        self.path.write_text(SOURCE, encoding="utf-8")
        with ulang.imports(self.sources):
            model = importlib.import_module(NAME)
            owner = weakref.ref(model.__ulang__)
            increment = model.increment
        del model
        gc.collect()
        self.assertIsNone(owner())
        with self.assertRaises(ulang.RuntimeError):
            increment(1)

    def test_foreign_thread_cannot_claim_or_replace_owner(self):
        with ThreadPoolExecutor(max_workers=1) as pool, ulang.imports(self.sources):
            with self.assertRaises(ImportError):
                pool.submit(importlib.import_module, NAME).result()
            model = importlib.import_module(NAME)
            owner = model.__ulang__
            with self.assertRaises(ImportError):
                pool.submit(importlib.reload, model).result()
            self.assertIs(model.__ulang__, owner)
            with self.assertRaises(ulang.RuntimeError):
                pool.submit(model.increment, 21).result()
            self.assertEqual(model.increment(21), 42)

    @unittest.skipUnless(SCIENTIFIC, "requires --scientific and CPU PyTorch")
    def test_tensor_identity_and_autograd(self):
        import torch

        self.path.write_text("pub fn squared(x: any) -> any: (x, (x*x).sum())")
        with ulang.imports(self.sources):
            model = importlib.import_module(NAME)
            x = torch.tensor([2.0, 3.0], requires_grad=True)
            original, loss = model.squared(x)
            self.assertIs(x, original)
            loss.backward()
            self.assertEqual(x.grad.tolist(), [4.0, 6.0])


if __name__ == "__main__":
    unittest.main()
