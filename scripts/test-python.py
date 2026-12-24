"""End-to-end tests with real scientific libraries and no external data."""

import argparse
import ast
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
EXAMPLES = ROOT / "examples"


def write_mnist_fixture(folder):
    """Write small IDX images with labels. These are synthetic, not MNIST."""
    raw = folder / "MNIST" / "raw"
    raw.mkdir(parents=True)
    for prefix, size in (("train", 32), ("t10k", 16)):
        images = bytearray(struct.pack(">IIII", 2051, size, 28, 28))
        labels = bytearray(struct.pack(">II", 2049, size))
        for i in range(size):
            labels.append(i % 10)
            images.extend((i * 17 + n) % 256 for n in range(784))
        (raw / f"{prefix}-images-idx3-ubyte").write_bytes(images)
        (raw / f"{prefix}-labels-idx1-ubyte").write_bytes(labels)


def run(binary, examples, script, *args):
    command = [binary, "run", examples / script]
    if args:
        command.extend(["--", *args])
    print(f"Running {script}", flush=True)
    result = subprocess.run(
        command, cwd=ROOT, stdout=subprocess.PIPE, text=True, timeout=120,
        check=True, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
    )
    print(result.stdout, end="", flush=True)
    return result.stdout


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def generate_interfaces(binary, examples, only):
    """Generate sidecars next to temporary copies. Never edit the checkout."""
    groups = {
        "torch": ("python-pytorch", ["torch", "torch.nn", "numpy"]),
        "scientific": ("python-scientific", ["numpy", "pandas", "scipy.linalg", "scipy.integrate"]),
    }
    for key, (name, modules) in groups.items():
        if only and only != key:
            continue
        directory = examples / name
        directory.mkdir()
        for extension in ("*.u", "*.py"):
            for source in (EXAMPLES / name).glob(extension):
                shutil.copyfile(source, directory / source.name)
        if key == "torch":
            shutil.copytree(EXAMPLES / name / "mnist-web", directory / "mnist-web")
        for module in modules:
            path = directory.joinpath(*module.split(".")).with_suffix(".ui")
            path.parent.mkdir(parents=True, exist_ok=True)
            subprocess.run(
                [binary, "python-stub", module, "-o", path], cwd=ROOT,
                check=True, timeout=60,
            )
        for command in (["check"], ["fmt", "--check"]):
            subprocess.run([binary, *command, directory], cwd=ROOT, check=True, timeout=60)


def verify(binary, examples, only):
    if only != "scientific":
        actual = ast.literal_eval(run(binary, examples, "python-pytorch/main.u").strip())
        expected = [[1.0, 2.4], [2.8, 4.5]]
        for a, b in zip(actual, expected, strict=True):
            for x, y in zip(a, b, strict=True):
                require(math.isclose(x, y, abs_tol=1e-5), (x, y))

        run(binary, examples, "python-pytorch/protocols.u")
        run(binary, examples, "python-pytorch/dlpack.u")
        run(binary, examples, "python-pytorch/custom-model.u")
        report = run(binary, examples, "python-pytorch/train.u")
        before, after = map(float, report.splitlines()[0][1:-1].split(", ")[1:])
        require(0 <= after < before * 1e-4, (before, after))
        with tempfile.TemporaryDirectory() as temp:
            write_mnist_fixture(Path(temp))
            checkpoint = Path(temp) / "model files/digits.pt"
            scores = Path(temp) / "scores.f32"
            offline = ["--device", "cpu", "--offline", "--root", temp, "--batch-size", "8"]
            report = run(
                binary, examples, "python-pytorch/mnist.u", *offline,
                "--train-batches", "4", "--test-batches", "2",
                "--save", checkpoint, "--save-logits", scores,
            )
            require("(step, 0, loss," in report and "(accuracy," in report, report)
            logits = scores.read_bytes()
            require(len(logits) == 16 * 10 * 4, "Wrong test score count")
            reloaded = run(
                binary, examples, "python-pytorch/mnist.u", *offline,
                "--load", checkpoint, "--save-logits", scores,
            )
            require("(step," not in reloaded and logits == scores.read_bytes(), "Checkpoint mismatch")
            output = Path(temp) / "standalone demo.html"
            run(
                binary, examples, "python-pytorch/mnist-play.u", "--no-open",
                "--checkpoint", checkpoint, "--output", output, "--root", temp,
            )
            html = output.read_text(encoding="utf-8")
            require("<script src=" not in html and 'href="style.css"' not in html, "Missing asset")
            data = json.loads(html.split("globalThis.MNIST_MODEL = ", 1)[1].split(";", 1)[0])
            require(sum(map(sum, data["counts"])) == 16, "Wrong test set in exported model")
            require(len(data["layers"]) == 5 and len(data["samples"]) == 16, "Incomplete model")
    if only != "torch":
        report = run(binary, examples, "python-scientific/main.u")
        integral = float(report.splitlines()[-1][1:-1].split(", ")[1])
        require(math.isclose(integral, 1 / 3, abs_tol=1e-12), integral)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, default=ROOT / "target/debug/ulang")
    parser.add_argument("--only", choices=("torch", "scientific"))
    parser.add_argument("--with-stubs", action="store_true",
                        help="generate and check temporary .ui files before execution")
    options = parser.parse_args()
    binary = options.ulang.resolve(strict=True)
    if options.with_stubs:
        with tempfile.TemporaryDirectory() as temp:
            generate_interfaces(binary, Path(temp), options.only)
            verify(binary, Path(temp), options.only)
    else:
        verify(binary, EXAMPLES, options.only)


if __name__ == "__main__":
    main()
