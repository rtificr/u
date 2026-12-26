"""Build a deterministic workspace source archive from public project paths."""

import argparse
import gzip
import io
from pathlib import Path
import re
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
PREFIX = "ulang-" + MANIFEST["package"]["version"]
OUTPUT = ROOT / "target" / "dist" / f"{PREFIX}-source.tar.gz"


def inputs():
    paths = [
        ".cargo/config.toml", ".github/workflows/ci.yml", ".gitignore",
        "Cargo.lock", "Cargo.toml", "README.md", "pyproject.toml",
        "python/ulang/__init__.py", "python/ulang/__init__.pyi",
        "python/ulang/_ipython.py", "python/ulang/_imports.py", "python/ulang/_worker.py",
        "python/ulang/py.typed",
    ]
    for package in MANIFEST["members"]:
        paths.extend([
            f"{package}/Cargo.toml", f"{package}/README.md", f"{package}/build.rs",
            f"{package}/src/**/*.rs", f"{package}/tests/**/*.rs",
            f"{package}/src/*.py", f"{package}/tests/fixtures/*.py",
        ])
    paths.extend([
        "docs/*.md", "scripts/*.py", "scripts/*.cjs",
        "crates/u-cli/src/doc/page.html", "crates/u-cli/src/doc/style.css",
        "crates/u-cli/src/doc/app.js",
        "tools/doc-ui/README.md", "tools/doc-ui/package.json", "tools/doc-ui/package-lock.json",
        "tools/doc-ui/tsconfig.json", "tools/doc-ui/build.mjs", "tools/doc-ui/src/*.ts",
        "tools/doc-ui/src/*.tsx",
        "tests/language/*.jsonl", "tests/language/README.md",
        "stdlib/core/*.u", "stdlib/core/README.md",
        "stdlib/python/README.md", "stdlib/python/*.ui", "stdlib/python/*.py", "stdlib/python/slots.txt",
        "examples/*.u", "examples/requirements.txt", "examples/python-*/*.u",
        "examples/python-*/*.ui", "examples/python-*/*.py", "examples/python-host/route.ipynb",
        "examples/python-*/README.md", "examples/python-*/requirements.txt",
        "examples/python-pytorch/mnist-web/index.html",
        "examples/python-pytorch/mnist-web/style.css",
        "examples/python-pytorch/mnist-web/*.js",
    ])
    paths.extend(f"editors/vscode-u/{item}" for item in [
        "README.md", ".npmignore", ".vscodeignore", "extension.js", "tasks.js", "python.js", "selection.js",
        "packages.js", "manifest.js", "pyright.js", "pythonMap.js", "pythonWorkspace.js", "pythonFeatures.js",
        "libraryDocs.js", "language-configuration.json", "package.json", "package-lock.json",
        "syntaxes/*.json", "test/*.js",
    ])
    files = {}
    for pattern in paths:
        for path in ROOT.glob(pattern):
            name = path.relative_to(ROOT).as_posix()
            if not path.is_file() or path.resolve() != path:
                raise SystemExit(f"Expected an ordinary source file at {name}")
            files[name] = path
    return dict(sorted(files.items()))


def markdown_prose(text):
    """Keep prose and heading text, excluding fenced code and its comments."""
    fence = None
    for line in text.splitlines(keepends=True):
        if fence is not None:
            if re.fullmatch(r" {0,3}" + fence + r"[ \t]*\n?", line):
                fence = None
            continue
        if opening := re.match(r" {0,3}(`{3,}|~{3,})", line):
            marker = opening[1]
            fence = marker[0] + "{" + str(len(marker)) + ",}"
        else:
            yield line


def check_links(files):
    """Check local Markdown references against what a recipient can open."""
    documents = {path: "".join(markdown_prose(path.read_text(encoding="utf-8")))
                 for name, path in files.items() if name.endswith(".md")}
    anchors = {
        path: {re.sub(r"[^\w -]", "", heading.lower()).replace(" ", "-")
               for heading in re.findall(r"^#+[ \t]+(.+)$", text, re.MULTILINE)}
        for path, text in documents.items()
    }
    all_paths = set(files.values())
    all_paths.update(parent for path in files.values() for parent in path.parents
                     if parent.is_relative_to(ROOT))
    checked = 0
    for path, text in documents.items():
        # Inline literals can contain source like Prediction[T](NamedTuple).
        # Keep a placeholder for labels such as [`model`](model.u).
        text = re.sub(r"(?<!`)(`+)(?!`).+?(?<!`)\1(?!`)", "_", text)
        for link in re.findall(r"\[[^\]]+\]\(([^)\s]+)\)", text):
            if link.startswith(("https://", "http://", "mailto:")):
                continue
            name, _, section = link.partition("#")
            dest = (path.parent / name).resolve() if name else path
            if dest not in all_paths or (
                section and dest in anchors and section not in anchors[dest]
            ):
                raise SystemExit(f"Broken source link in {path.relative_to(ROOT)}: {link}")
            checked += 1
    print(f"Verified {checked} local links in {len(documents)} packaged guides")


def package(files):
    check_links(files)
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=OUTPUT.parent) as folder:
        archive = Path(folder) / OUTPUT.name
        with archive.open("wb") as out, gzip.GzipFile(
            filename="", mode="wb", fileobj=out, mtime=0,
        ) as compressed, tarfile.open(fileobj=compressed, mode="w") as tar:
            for name, path in files.items():
                data = path.read_bytes()
                header = tarfile.TarInfo(f"{PREFIX}/{name}")
                header.size = len(data)
                header.mode = 0o644
                tar.addfile(header, io.BytesIO(data))
        with tarfile.open(archive, "r:gz") as tar:
            if tar.getnames() != [f"{PREFIX}/{name}" for name in files]:
                raise SystemExit("Archive inventory changed")
            for name, path in files.items():
                member = tar.extractfile(f"{PREFIX}/{name}")
                if member is None or member.read() != path.read_bytes():
                    raise SystemExit(f"Source changed during packaging at {name}")
        archive.replace(OUTPUT)
    print(f"Verified {len(files)} files in {OUTPUT.relative_to(ROOT)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--list", action="store_true", help="print source paths without writing")
    if parser.parse_args().list:
        print(*inputs(), sep="\n")
    else:
        package(inputs())
