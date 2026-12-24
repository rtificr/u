"""Compare warmed U and Python CPU tensor loops in one embedded PyTorch process."""

import argparse
from copy import deepcopy
import json
import os
from pathlib import Path
import platform
import shutil
from statistics import median, quantiles
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
SEED = 71
WARMUP = 5

# The enclosing callback and argument conversions occur before each timer.
U_LOOPS = """
use time
use torch.nn.functional as F
use benchmark_driver

fn project(x: any, weight: any, bias: any, readout: any, steps: int) -> (int, any) {
    let output: any = ()
    let start = time.perf_counter_ns()
    for _ in range(steps) {
        output = F.gelu(x @ weight + bias) @ readout
    }
    (time.perf_counter_ns() - start, output)
}

fn train(model: any, optimizer: any, x: any, labels: any, steps: int) -> (int, any) {
    let loss: any = ()
    let start = time.perf_counter_ns()
    for _ in range(steps) {
        optimizer.zero_grad(set_to_none: true)
        loss = F.cross_entropy(model(x), labels)
        loss.backward()
        optimizer.step()
    }
    (time.perf_counter_ns() - start, loss)
}
"""


def project(x, weight, bias, readout, steps):
    import torch.nn.functional as F

    start = time.perf_counter_ns()
    for _ in range(steps):
        output = F.gelu(x @ weight + bias) @ readout
    return time.perf_counter_ns() - start, output


def train(model, optimizer, x, labels, steps):
    import torch.nn.functional as F

    start = time.perf_counter_ns()
    for _ in range(steps):
        optimizer.zero_grad(set_to_none=True)
        loss = F.cross_entropy(model(x), labels)
        loss.backward()
        optimizer.step()
    return time.perf_counter_ns() - start, loss


def compare(u_loop, py_loop, prepare, steps, pairs):
    """Return paired nanosecond samples after checking warm and measured passes."""
    import torch

    times = {"u": [], "python": []}
    loops = [("u", u_loop), ("python", py_loop)]
    for pair in range(-1, pairs):
        outputs = {}
        count = WARMUP if pair < 0 else steps
        order = loops if pair % 2 == 0 else reversed(loops)
        for language, loop in order:
            args, check = prepare()
            elapsed, result = loop(*args, count)
            outputs[language] = check(result)
            if pair >= 0:
                times[language].append(elapsed)
        torch.testing.assert_close(outputs["u"], outputs["python"], rtol=0, atol=0)
    return times


def measure(u_project, u_train, steps, pairs):
    # Executed as benchmark_driver inside U. Both implementations see the
    # very same tensors, PyTorch build, allocator, thread pools and CPU.
    import torch
    import torch.nn as nn
    import torch.nn.functional as F

    torch.set_num_threads(1)
    torch.set_num_interop_threads(1)
    torch.manual_seed(SEED)
    runs = {}

    def check_projection(output):
        if not torch.isfinite(output).all() or not output.any():
            raise AssertionError("Expected finite, nonzero projection scores")
        return output

    with torch.inference_mode():
        for batch, width in ((16, 128), (256, 512)):
            x = torch.randn(batch, width)
            weight = torch.randn(width, width) / width**0.5
            bias = torch.randn(width)
            readout = torch.randn(width, 32) / width**0.5

            def projection_inputs():
                return (x, weight, bias, readout), check_projection

            name = f"project {batch}x{width}"
            runs[name] = compare(u_project, project, projection_inputs, steps, pairs)

    x = torch.randn(128, 128)
    labels = torch.randint(16, (128,))
    base = nn.Sequential(nn.Linear(128, 256), nn.GELU(), nn.Linear(256, 16))
    with torch.no_grad():
        initial_loss = F.cross_entropy(base(x), labels).item()

    def training_inputs():
        # Reset both weights and optimizer outside every timed interval.
        model = deepcopy(base)
        optimizer = torch.optim.SGD(model.parameters(), lr=0.05)

        @torch.no_grad()
        def check(loss):
            final = F.cross_entropy(model(x), labels)
            if not 0 <= final.item() < initial_loss:
                raise AssertionError(f"Loss did not fall: {initial_loss} -> {final.item()}")
            return loss.detach(), final, model.state_dict()

        return (model, optimizer, x, labels), check

    runs["train 128x128"] = compare(u_train, train, training_inputs, steps, pairs)
    print(json.dumps({
        "python": platform.python_version(), "torch": torch.__version__,
        "platform": platform.platform(), "threads": torch.get_num_threads(),
        "interop_threads": torch.get_num_interop_threads(), "seed": SEED, "warmup": WARMUP,
        "steps": steps, "pairs": pairs, "times_ns": runs,
    }), flush=True)


def summary(report):
    print(f"{report['ulang']} | Python {report['python']} | torch {report['torch']} | {report['platform']}")
    print(f"{report['pairs']} pairs x {report['steps']} steps, one CPU thread, seed {report['seed']}")
    print("Final projections, last and post-update losses, and final parameters matched exactly.")
    if report["pairs"] < 4:
        print("Short verification run. Collect more pairs on an idle machine for timings.")
    print("Workload             U µs/step   Python µs/step    paired U/Python (IQR)")
    for name, times in report["times_ns"].items():
        ratios = [a / b for a, b in zip(times["u"], times["python"], strict=True)]
        q1, _, q3 = quantiles(ratios, n=4, method="inclusive")
        divisor = report["steps"] * 1000
        u = median(times["u"]) / divisor
        py = median(times["python"]) / divisor
        print(f"{name:<20} {u:>9.2f} {py:>16.2f} {median(ratios):>12.3f} ({q1:.3f}–{q3:.3f})")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, default=ROOT / "target/release/ulang")
    parser.add_argument("--quick", action="store_true", help="Check correctness with short timings")
    parser.add_argument("--json", action="store_true", help="Print environment and raw paired times")
    args = parser.parse_args()
    binary = args.ulang.resolve(strict=True)
    steps, pairs = (8, 2) if args.quick else (100, 12)
    with tempfile.TemporaryDirectory(prefix="ulang-ml-") as folder:
        program = Path(folder) / "bench.u"
        program.write_text(
            U_LOOPS + f"\nbenchmark_driver.measure(project, train, {steps}, {pairs})\n",
            encoding="utf-8",
        )
        shutil.copyfile(__file__, Path(folder) / "benchmark_driver.py")
        raw = subprocess.check_output(
            [binary, "run", program], cwd=ROOT, text=True, timeout=240,
            env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "TMPDIR": folder,
                 "OMP_NUM_THREADS": "1", "OPENBLAS_NUM_THREADS": "1", "MKL_NUM_THREADS": "1"},
        )
    report = json.loads(raw)
    report["ulang"] = subprocess.check_output([binary, "--version"], text=True, timeout=10).strip()
    if args.json:
        print(json.dumps(report))
    else:
        summary(report)


if __name__ == "__main__":
    main()
