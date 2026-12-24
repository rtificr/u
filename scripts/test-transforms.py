"""Check U torch.func derivatives using closed-form logistic regression and math."""

import argparse
import json
import math
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / "examples/python-pytorch/transforms.u"


def dot(left, right):
    return math.fsum(a * b for a, b in zip(left, right, strict=True))


def check(name, actual, expected):
    if isinstance(expected, list):
        if not isinstance(actual, list) or len(actual) != len(expected):
            raise AssertionError(f"Wrong shape for {name}: {actual}")
        for i, (a, b) in enumerate(zip(actual, expected, strict=True)):
            check(f"{name}[{i}]", a, b)
    elif not math.isclose(actual, expected, rel_tol=1e-11, abs_tol=1e-12):
        raise AssertionError(f"{name}: expected {expected}, got {actual}")


def verify(report):
    x, y = report["features"], report["labels"]
    weights, direction = report["weights"], report["direction"]
    n, width = len(x), len(weights)
    if (n, width) != (5, 3) or set(y) != {0, 1}:
        raise AssertionError("Expected five binary observations with three features")

    # dL/dw = (sigmoid(x·w) - y) x. The mean Hessian is X^T D X / n
    # with D[i,i] = p[i] (1 - p[i]). No tensor or AD library is used here.
    p = [1 / (1 + math.exp(-dot(row, weights))) for row in x]
    gradients = [
        [(prob - label) * a for a in row]
        for row, prob, label in zip(x, p, y, strict=True)
    ]
    mean = [math.fsum(column) / n for column in zip(*gradients, strict=True)]
    hessian = [
        [
            math.fsum(prob * (1 - prob) * row[j] * row[k]
                      for row, prob in zip(x, p, strict=True)) / n
            for k in range(width)
        ]
        for j in range(width)
    ]
    check("gradients", report["gradients"], gradients)
    check("mean", report["mean"], mean)
    check("hessian", report["hessian"], hessian)
    check("product", report["product"], [dot(row, direction) for row in hessian])

    norms = [math.hypot(*row) for row in gradients]
    index = max(range(n), key=norms.__getitem__)
    if report["index"] != index or index != 4:
        raise AssertionError(f"Unexpected sample index {report['index']}")
    flipped = abs(p[index] - (1 - y[index])) * math.hypot(*x[index])
    check("flipped_norm", report["flipped_norm"], flipped)
    if flipped * 50 >= norms[index]:
        raise AssertionError("Expected a large drop after changing the label")
    print(f"Sample {index} gradient norm {norms[index]:.4f} -> {flipped:.4f}")
    print("All gradients, the mean Hessian and its directional product match the formulas")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, default=ROOT / "target/debug/ulang")
    args = parser.parse_args()
    output = subprocess.check_output(
        [args.ulang.resolve(strict=True), "run", EXAMPLE, "--", "--json"],
        cwd=ROOT, text=True, timeout=120,
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "OMP_NUM_THREADS": "1",
             "MKL_NUM_THREADS": "1", "OPENBLAS_NUM_THREADS": "1"},
    )
    verify(json.loads(output))


if __name__ == "__main__":
    main()
