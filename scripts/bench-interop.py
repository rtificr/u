"""Measure warm end-to-end calls from U into a local Python module.

python scripts/bench-interop.py target/release/ulang
python scripts/bench-interop.py /path/to/old/ulang /path/to/new/ulang --repeat 12
"""

import argparse
import json
from pathlib import Path
from statistics import median
import subprocess
import tempfile


API = """
def shift(x):
    return x + 1


def weight(x, *, scale=1):
    return x * scale


class Bias:
    def __init__(self):
        self.value = 1

    def apply(self, x):
        return self.value + x


def make():
    return Bias()


def is_float(x):
    return type(x) is float
"""

INTERFACE = """
module bench_api

class Bias {
    const value: int
    fn apply(x: int) -> int
}

fn make() -> Bias
fn shift(x: int) -> int
fn weight(x: int, *, scale: int = ...) -> int
fn is_float(x: float) -> bool
"""

DRIVER = """
import json
from time import process_time_ns


def measure(n, *functions):
    times = []
    for function in functions:
        if function(100) != 5050:
            raise AssertionError("incorrect warmup result")
        start = process_time_ns()
        result = function(n)
        elapsed = process_time_ns() - start
        if result != n * (n + 1) // 2:
            raise AssertionError(f"incorrect sum {result} for {n} iterations")
        times.append(elapsed / n)
    print(json.dumps(times), flush=True)
"""

CASES = {
    "direct": "bench_api.shift(i)",
    "saved": "shift(i)",
    "keyword": "bench_api.weight(i + 1, scale: 1)",
    "field": "bias.value + i",
    "method": "bias.apply(i)",
    "nested": "bench_api.weight(bias.apply(i), scale: 1)",
    "control": "offset(i)",
}


def source(n, typed):
    # Check the interface really is active. Only the declared float parameter
    # widens the integer argument before the Python function receives it.
    prefix = """use bench_api
use bench_control

let shift = bench_api.shift
let bias = bench_api.make()
fn offset(i: any) -> int: i + 1
"""
    parts = [prefix, f"assert(bench_api.is_float(1) == {str(typed).lower()})\n"]
    for name, expr in CASES.items():
        parts.append(f"""
fn test_{name}(n: int) -> int {{
    let result = 0
    for i in range(n) {{ result += {expr} }}
    result
}}
""")
    functions = ", ".join(f"test_{name}" for name in CASES)
    parts.append(f"\nbench_control.measure({n}, {functions})\n")
    return "".join(parts)


def compare(binaries, n, repeat):
    modes = {}
    with tempfile.TemporaryDirectory(prefix="ulang-calls-") as tmp:
        for mode in ("dynamic", "typed"):
            folder = Path(tmp) / mode
            folder.mkdir()
            (folder / "bench_api.py").write_text(API, encoding="utf-8")
            (folder / "bench_control.py").write_text(DRIVER, encoding="utf-8")
            if mode == "typed":
                (folder / "bench_api.ui").write_text(INTERFACE, encoding="utf-8")
            script = folder / "bench.u"
            script.write_text(source(n, mode == "typed"), encoding="utf-8")
            samples = [[] for _ in binaries]
            for trial in range(repeat):
                # Rotate which binary runs first to balance process order.
                for j in range(len(binaries)):
                    i = (trial + j) % len(binaries)
                    text = subprocess.check_output(
                        [binaries[i], "run", script], text=True, timeout=180,
                    )
                    samples[i].append(dict(zip(CASES, json.loads(text), strict=True)))
            modes[mode] = samples
    return modes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", nargs="+", type=Path)
    parser.add_argument("--repeat", type=int, default=9)
    parser.add_argument("--size", type=int, default=20_000)
    parser.add_argument("--quick", action="store_true", help="check both interfaces without timing claims")
    parser.add_argument("--json", action="store_true", help="output raw CPU nanoseconds per iteration")
    args = parser.parse_args()
    if min(args.size, args.repeat) < 1:
        parser.error("--size and --repeat must be positive")
    n, repeat = (100, 1) if args.quick else (args.size, args.repeat)
    binaries = [str(path.resolve(strict=True)) for path in args.binaries]
    samples = compare(binaries, n, repeat)
    if args.json:
        print(json.dumps({"size": n, "binaries": binaries, "ns_per_iteration": samples}))
    elif args.quick:
        print(f"Verified {len(CASES)} cases per binary with dynamic and typed Python imports.")
    else:
        print(f"Median process CPU ns per iteration over {repeat} runs of {n} iterations.")
        for i, binary in enumerate(binaries, 1):
            print(f"{i:3}  {binary}")
        for mode, results in samples.items():
            print(mode)
            for name in CASES:
                values = (median(row[name] for row in trials) for trials in results)
                print(f"  {name:10}", *(f"{ns:9.1f}" for ns in values))


if __name__ == "__main__":
    main()
