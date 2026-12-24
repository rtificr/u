"""Build an offline Python source release with a matching, locked Rust workspace."""

import argparse
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tarfile
import tempfile
import tomllib


SOURCE = runpy.run_path(str(Path(__file__).with_name("package-source.py")))
ROOT = SOURCE["ROOT"]
NAME = SOURCE["PREFIX"]
ENV = {**os.environ, "CARGO_NET_OFFLINE": "true", "PYTHONDONTWRITEBYTECODE": "1"}


def pins(root):
    packages = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))["package"]
    return {(p["name"], p["version"], p.get("source"), p.get("checksum")) for p in packages}


def archive(root, out, allowed):
    subprocess.run(["maturin", "sdist", "--out", out], cwd=root, check=True, env=ENV)
    path = out / (NAME + ".tar.gz")
    with tarfile.open(path) as package:
        seen = set()
        for member in package:
            prefix, _, name = member.name.partition("/")
            if (prefix != NAME or name not in allowed or name in seen or not member.isfile()):
                raise SystemExit(f"Unexpected Python source entry {member.name}")
            seen.add(name)
        required = {name for name in allowed if name.startswith(("stdlib/core/", "python/ulang/"))
                    and not name.endswith(".md")}
        required.update({"PKG-INFO", "pyproject.toml", "Cargo.toml", "Cargo.lock",
                         "stdlib/python/bridge.py", "stdlib/python/python.ui", "stdlib/python/slots.txt",
                         "crates/u-project/src/inspect_python.py", "crates/u-python-ext/README.md"})
        if missing := required - seen:
            raise SystemExit(f"Missing Python sources {sorted(missing)}")
        package.extractall(out, filter="data")
    return out / NAME, path


def resolve(root, *args):
    subprocess.run(["cargo", "metadata", "--offline", "--format-version", "1", *args],
                   cwd=root, env=ENV, check=True, stdout=subprocess.DEVNULL)


def build(destination):
    # Restrict packaging to the same public inputs as the full source release.
    files = SOURCE["inputs"]()
    allowed = set(files) | {"PKG-INFO"}
    destination.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=destination) as tmp:
        base = Path(tmp)
        source = base / "workspace"
        for name, path in files.items():
            target = source / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, target)
        resolve(source, "--locked")
        # Maturin selects just the extension and its dependencies. Cargo
        # drops lock entries for the omitted CLI, LSP and native FFI crates.
        # This is done on the extracted tree and must never update a pin.
        subset, _ = archive(source, base / "subset", allowed)
        resolve(subset)
        if added := pins(subset) - pins(source):
            raise SystemExit(f"Unexpected changes to dependency pins {added}")
        final, path = archive(subset, base / "final", allowed)
        if pins(final) != pins(subset):
            raise SystemExit("Python release changed dependency pins during packaging")
        resolve(final, "--locked")
        path.replace(destination / path.name)
        print(f"Verified Python sdist and offline lockfile in {destination / path.name}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "dist")
    build(parser.parse_args().out.resolve())
