"""Exercise the optional IPython extension from an installed U wheel.

Run with --scientific to check tensor identity and gradients with CPU PyTorch.
No live kernel, notebook server or user profile is needed.
"""

from contextlib import chdir
import os
from pathlib import Path
import sys
import tempfile
import unittest

import ulang

SCIENTIFIC = "--scientific" in sys.argv
if SCIENTIFIC:
    sys.argv.remove("--scientific")


class CellTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if "IPython" in sys.modules or "ulang._ipython" in sys.modules:
            raise AssertionError("import ulang eagerly imported the IPython extension")
        profile = tempfile.TemporaryDirectory(prefix="ulang-ipython-")
        cls.addClassCleanup(profile.cleanup)
        os.environ["IPYTHONDIR"] = profile.name
        from IPython.core.error import UsageError
        from IPython.core.interactiveshell import InteractiveShell
        from traitlets.config import Config

        cls.usage_error = UsageError
        config = Config({"HistoryManager": {"hist_file": ":memory:"}})
        cls.shell = InteractiveShell.instance(config=config)
        cls.addClassCleanup(InteractiveShell.clear_instance)

    def setUp(self):
        self.shell.run_line_magic("load_ext", "ulang")

    def tearDown(self):
        self.shell.extension_manager.unload_extension("ulang")
        for name in ("model", "modèle", "samples", "loss", "events", "answer"):
            value = self.shell.user_ns.pop(name, None)
            if isinstance(value, ulang.Module):
                value.close()

    def execute(self, source):
        result = self.shell.run_cell(source, silent=True)
        result.raise_error()
        self.assertIsNone(result.result)

    def test_relative_import_and_call_from_a_python_cell(self):
        with tempfile.TemporaryDirectory() as directory, chdir(directory):
            helper = Path("helper.u")
            helper.write_text("pub fn double(x: int) -> int: 2*x", encoding="utf-8")
            self.execute("%%u model\nuse helper\npub fn score(x: int) -> int: helper.double(x)")
            self.execute("answer = model.score(21)")
            self.assertEqual(self.shell.user_ns["answer"], 42)
            self.assertEqual(set(Path().iterdir()), {helper})

    def test_error_preserves_the_original_owner_and_cell_line_numbers(self):
        self.execute("%%u model\npub let value = 42")
        original = self.shell.user_ns["model"]
        for error, source, line in [
            (ulang.CompileError, 'let x: int = "bad"', 2),
            (ulang.RuntimeError, "let n = 0\nlet x = 1 / n", 3),
            (ValueError, 'use builtins\nbuiltins.int("bad")', None),
        ]:
            with self.assertRaises(error) as caught:
                self.shell.run_cell_magic("u", "model", source)
            if line:
                self.assertEqual(caught.exception.lineno, line)
                self.assertTrue(caught.exception.filename.endswith("-model.u"))
            self.assertIs(self.shell.user_ns["model"], original)
            self.assertEqual(original.value, 42)

    def test_rebind_reload_and_unload_preserve_retained_owners(self):
        self.execute("%%u model\npub fn value() -> int: 6")
        original = self.shell.user_ns["model"]
        self.addCleanup(original.close)
        callback = original.value
        self.execute("%%u model\npub fn value() -> int: 7")
        current = self.shell.user_ns["model"]
        self.assertIsNot(current, original)
        self.shell.run_line_magic("reload_ext", "ulang")
        self.assertIsNotNone(self.shell.find_cell_magic("u"))
        self.shell.run_line_magic("unload_ext", "ulang")
        self.assertIsNone(self.shell.find_cell_magic("u"))
        self.assertEqual(callback() * current.value(), 42)

    def test_target_is_a_literal_identifier_and_never_interpolated(self):
        events = []
        self.shell.push({"events": events})
        for target in ("", "a b", "class", "a.b", "a[0]", "9x", "get_ipython",
                       "__builtins__", "$events", "{events.append(1)}", "x; events.append(2)"):
            with self.subTest(target=target), self.assertRaises(self.usage_error):
                self.shell.run_cell_magic("u", target, "pub let value = 2")
        self.assertEqual(events, [])
        self.execute("%%u modèle\npub let value = 42")
        self.execute("answer = modèle.value")
        self.assertEqual(self.shell.user_ns["answer"], 42)

    def test_existing_or_replacement_magics_are_left_alone(self):
        def line(text):
            return text

        def replacement(name, source):
            return name, source

        shell = self.shell
        shell.run_line_magic("unload_ext", "ulang")
        manager = shell.magics_manager
        shell.register_magic_function(line, "line", "u")
        try:
            shell.run_line_magic("load_ext", "ulang")
            self.assertIs(shell.find_line_magic("u"), line)
            shell.register_magic_function(replacement, "cell", "u")
            shell.run_line_magic("unload_ext", "ulang")
            self.assertIs(shell.find_cell_magic("u"), replacement)
            with self.assertRaises(self.usage_error):
                shell.run_line_magic("load_ext", "ulang")
            self.assertIs(shell.find_cell_magic("u"), replacement)
            self.assertIs(shell.find_line_magic("u"), line)
        finally:
            for kind, function in (("line", line), ("cell", replacement)):
                if manager.magics[kind].get("u") is function:
                    del manager.magics[kind]["u"]
                if getattr(manager.user_magics, "u", None) is function:
                    del manager.user_magics.u

    @unittest.skipUnless(SCIENTIFIC, "pass --scientific with CPU PyTorch installed")
    def test_tensor_identity_and_gradient_across_cells(self):
        import torch

        samples = torch.tensor([2.0, 3.0], requires_grad=True)
        self.shell.push({"samples": samples})
        self.execute(
            "%%u model\npub fn identity(x: any) -> any: x\n"
            "pub fn energy(x: any) -> any: (x*x).sum()"
        )
        self.assertIs(self.shell.user_ns["model"].identity(samples), samples)
        self.execute("loss = model.energy(samples)\nloss.backward()")
        self.assertEqual(samples.grad.tolist(), [4, 6])


if __name__ == "__main__":
    unittest.main(verbosity=2)
