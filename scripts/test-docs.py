"""Check and execute the standalone examples shipped in the U reference."""

import argparse
from pathlib import Path
import re
import runpy
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PAGES = [
    "README.md",
    "docs/using-ulang.md",
    "docs/naming.md",
    "docs/documentation.md",
    "docs/upgrading.md",
    "docs/grammar.md",
    "docs/type-system.md",
    "docs/runtime.md",
    "docs/collections.md",
    "docs/formatting.md",
    "docs/vm.md",
    "docs/native.md",
    "stdlib/core/README.md",
    "stdlib/python/README.md",
    "examples/python-pytorch/README.md",
]
BLOCK = re.compile(r"^```(u|ui)( scientific)?\n(.*?)^```[ \t]*$", re.MULTILINE | re.DOTALL)
# A named Python example supplies a local module for the next U program.
MODULE = re.compile(r"^```python ([a-zA-Z_]\w*)\.py\n(.*?)^```[ \t]*$",
                    re.MULTILINE | re.DOTALL)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, default=ROOT / "target/debug/ulang")
    parser.add_argument("--scientific", action="store_true", help="include CPU scientific examples")
    args = parser.parse_args()
    binary = args.ulang.resolve(strict=True)
    distribution = runpy.run_path(str(ROOT / "scripts/package-source.py"))
    distribution["check_links"](distribution["inputs"]())
    count = 0
    for name in PAGES:
        content = (ROOT / name).read_text(encoding="utf-8")
        matches = list(BLOCK.finditer(content))
        if not matches:
            raise SystemExit(f"{name}: no U or interface examples found")
        start = 0
        for match in matches:
            modules = MODULE.findall(content, start, match.start())
            start = match.end()
            lang, scientific, source = match.groups()
            if scientific and not args.scientific:
                continue
            count += 1
            line = content[:match.start()].count("\n") + 1
            interface = lang == "ui"
            with tempfile.TemporaryDirectory() as folder:
                directory = Path(folder)
                for module_name, code in modules:
                    (directory / f"{module_name}.py").write_text(code, encoding="utf-8")
                    stub = subprocess.run(
                        [binary, "python-stub", "--static", module_name, "-o", f"{module_name}.ui"],
                        cwd=directory, capture_output=True, text=True, timeout=20,
                    )
                    if stub.returncode:
                        raise SystemExit(f"{name}:{line} python-stub\n{stub.stderr}")
                if interface:
                    module = re.search(r"^module\s+([\w.]+)", source, re.MULTILINE)
                    path = directory.joinpath(*module[1].split(".")).with_suffix(".ui")
                else:
                    path = directory / "main.u"
                path.parent.mkdir(exist_ok=True, parents=True)
                path.write_text(source, encoding="utf-8")
                commands = ["check"] if interface else ["check", "run"]
                rendered = None
                for command in commands:
                    flags = ["--style"] if command == "check" and not interface else []
                    result = subprocess.run(
                        [binary, command, *flags, path], cwd=directory, timeout=20,
                        capture_output=True, text=True,
                    )
                    if result.returncode:
                        raise SystemExit(f"{name}:{line} {command}\n{result.stderr}")
                    if command == "run":
                        rendered = result.stdout
                        # A text block immediately following a program is
                        # the sample's expected standard output.
                        output = re.match(r"\s*```text\n(.*?)^```[ \t]*$",
                                          content[match.end():], re.MULTILINE | re.DOTALL)
                        if output and rendered != output.group(1):
                            raise SystemExit(f"{name}:{line} expected:\n{output[1]}got:\n{rendered}")
                subprocess.run([binary, "fmt", path], cwd=directory, check=True, timeout=20,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
                subprocess.run([binary, "fmt", "--check", path],
                               cwd=directory, check=True, timeout=20)
                if path.read_text(encoding="utf-8") != source:
                    action = "check" if interface else "run"
                    after = subprocess.check_output(
                        [binary, action, path], cwd=directory, text=True, timeout=20,
                    )
                    if not interface and after != rendered:
                        raise SystemExit(f"{name}:{line} output changed after formatting")
    print(f"Verified {count} U and interface examples in {len(PAGES)} documents")


if __name__ == "__main__":
    main()
