"""Compare an existing offline MNIST checkpoint with all bundled JS predictions."""

import argparse
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
TEST_COUNT = 10_000


def validate_data(root):
    raw = root / "MNIST/raw"
    processed = root / "MNIST/processed"
    if all((processed / name).is_file() for name in ("training.pt", "test.pt")):
        raise ValueError("Use an MNIST root without legacy processed files that shadow raw IDX data")
    # torchvision checks for both splits even when evaluating the test set.
    for split, count in (("train", 60_000), ("t10k", TEST_COUNT)):
        for kind, header, width in (
            ("images-idx3-ubyte", struct.pack(">4I", 2051, count, 28, 28), 784),
            ("labels-idx1-ubyte", struct.pack(">2I", 2049, count), 1),
        ):
            path = raw / f"{split}-{kind}"
            if not path.is_file():
                raise ValueError(f"Missing offline MNIST data: {path}")
            with path.open("rb") as incoming:
                if incoming.read(len(header)) != header or path.stat().st_size != len(header) + count * width:
                    raise ValueError(f"Wrong IDX header or length: {path}")
    labels = (raw / "t10k-labels-idx1-ubyte").read_bytes()[8:]
    if max(labels) > 9:
        raise ValueError("Test labels must be digits")
    return labels


def check_logits(path, labels):
    data = path.read_bytes()
    row = struct.Struct("<10f")
    if len(data) != row.size * len(labels):
        raise AssertionError(f"Wrong logit file length: {len(data)}")
    correct = 0
    for i, (logits, label) in enumerate(zip(row.iter_unpack(data), labels, strict=True)):
        if not all(map(math.isfinite, logits)):
            raise AssertionError(f"Non-finite logit on test image {i}")
        correct += logits.index(max(logits)) == label
    if correct != 9953:
        raise AssertionError(f"Expected the bundled checkpoint's 9953 correct answers, got {correct}")
    return correct


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, default=ROOT / "target/release/ulang")
    parser.add_argument("--root", type=Path, default=ROOT / "data")
    parser.add_argument("--checkpoint", type=Path, default=ROOT / "target/dist/mnist.pt")
    parser.add_argument("--node", default="node")
    args = parser.parse_args()
    root = args.root.resolve()
    try:
        labels = validate_data(root)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    checkpoint = args.checkpoint.resolve()
    if not checkpoint.is_file() or not checkpoint.stat().st_size:
        parser.error(f"Missing or empty offline checkpoint: {checkpoint}")
    binary = args.ulang.resolve()
    if not binary.is_file():
        parser.error(f"Missing U CLI: {binary}")
    node = shutil.which(args.node)
    if not node:
        parser.error(f"Node.js executable required: {args.node}")

    with tempfile.TemporaryDirectory(prefix="ulang-mnist-") as folder:
        logits = Path(folder) / "scores.f32"
        env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "TMPDIR": folder,
               "OMP_NUM_THREADS": "1", "OPENBLAS_NUM_THREADS": "1", "MKL_NUM_THREADS": "1"}
        report = subprocess.check_output(
            [binary, "run", ROOT / "examples/python-pytorch/mnist.u", "--",
             "--offline", "--root", root, "--device", "cpu", "--load", checkpoint,
             "--save-logits", logits],
            cwd=ROOT, env=env, text=True, timeout=240,
        )
        print(report, end="", flush=True)
        correct = check_logits(logits, labels)
        if f"(correct, {correct}, tested, {TEST_COUNT})" not in report:
            raise AssertionError("The U evaluation disagrees with the raw scores and labels")
        subprocess.run(
            [node, ROOT / "scripts/test-mnist.cjs", root, logits],
            cwd=ROOT, env=env, check=True, timeout=600,
        )


if __name__ == "__main__":
    main()
