"""Run the Python-host example notebook offline with its installed U wheel."""

from contextlib import chdir
import json
import os
from pathlib import Path
import re
import sys
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / "examples" / "python-host"


def check_guides():
    """Execute the actual published Python cells with independent namespaces."""
    from IPython.core.interactiveshell import InteractiveShell
    from traitlets.config import Config

    def blocks(name):
        text = (ROOT / name).read_text(encoding="utf-8")
        parts = re.findall(r"^```(?:python|ipython)\n(.*?)^```[ \t]*$", text, re.M | re.S)
        if not parts:
            raise AssertionError(f"No published Python cells in {name}")
        return parts

    count = 0
    for name in ("README.md", "examples/python-host/README.md"):
        with chdir(ROOT):
            for source in blocks(name):
                exec(compile(source, name, "exec"), {"__name__": "__main__"})
                count += 1
    guide = "crates/u-python-ext/README.md"
    with TemporaryDirectory(prefix="ulang-guide-") as folder, chdir(folder):
        Path("model.u").write_text("pub fn double(x: int) -> int: 2*x\n", encoding="utf-8")
        shell = InteractiveShell.instance(
            config=Config({"HistoryManager": {"hist_file": ":memory:"}})
        )
        try:
            for source in blocks(guide):
                shell.run_cell(source, store_history=False, silent=True).raise_error()
                count += 1
            shell.user_ns["model"].close()
        finally:
            InteractiveShell.clear_instance()
    print(f"Verified {count} Python and IPython examples in 3 guides")


def run():
    # Import IPython only after selecting a disposable profile.
    from IPython.core.interactiveshell import InteractiveShell
    from traitlets.config import Config
    import torch

    torch.set_num_threads(1)
    notebook = json.loads(Path("route.ipynb").read_text(encoding="utf-8"))
    config = Config({"HistoryManager": {"hist_file": ":memory:"}})
    shell = InteractiveShell.instance(config=config)
    count = 0
    try:
        for cell in notebook["cells"]:
            if cell["cell_type"] != "code":
                continue
            if cell["execution_count"] is not None or cell["outputs"]:
                raise AssertionError(f"Clear saved notebook results in {cell['id']}")
            source = "".join(cell["source"])
            result = shell.run_cell(source, store_history=False, silent=True)
            try:
                result.raise_error()
            except Exception as error:
                error.add_note(f"Failed in route.ipynb cell {cell['id']}")
                raise
            count += 1
        assert shell.user_ns["teams"] == ["video", "audio", "video"]
        assert shell.user_ns["router"].closed
        print(f"All {count} code cells passed in route.ipynb")
    finally:
        InteractiveShell.clear_instance()


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(EXAMPLE))
    with TemporaryDirectory(prefix="ulang-notebook-") as home, chdir(EXAMPLE):
        os.environ.update(HOME=home, IPYTHONDIR=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home)
        run()
        check_guides()
