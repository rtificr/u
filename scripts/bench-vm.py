"""Compare checked U workloads, optionally with equivalent CPython programs.

  python scripts/bench-vm.py target/release/ulang
  python scripts/bench-vm.py target/release/ulang --engines bytecode python --warm
  python scripts/bench-vm.py target/release/ulang --conditional --engines bytecode python --warm
"""
import argparse
import platform
import subprocess
import sys
import tempfile
from pathlib import Path
from statistics import median
from textwrap import indent
from time import perf_counter


def workloads(n):
    """Yield name, U (helpers, body), Python (helpers, body)."""
    # Every program checks its result. Even old CLIs without bytecode support
    # for assert() can run the same source in interpreter and automatic modes.
    expected = n * (n - 1) // 2
    yield "while", ("", f"""
let total: int = 0
let i: int = 0
while i < {n} {{
    total = total + i
    i++
}}
if total != {expected} {{ let failed = 1 / 0 }}
"""), ("", f"""
total = 0
i = 0
while i < {n}:
    total = total + i
    i += 1
if total != {expected}: raise AssertionError(total)
""")

    expected = n // 2 if n % 2 else -(n // 2)
    yield "branch", ("", f"""
let result: int = 0
for i in range(0, {n}) {{
    if i % 2 == 0 {{
        result = result + i
    }} else {{
        result = result - i
    }}
}}
if result != {expected} {{ let failed = 1 / 0 }}
"""), ("", f"""
result = 0
for i in range(0, {n}):
    if i % 2 == 0:
        result = result + i
    else:
        result = result - i
if result != {expected}: raise AssertionError(result)
""")

    expected = n * (n + 3) / 4
    yield "affine", ("""
fn affine(x: float, weight: float, bias: float) -> float {
    x * weight + bias
}
""", f"""
let total: float = 0.0
for i in range(0, {n}) {{
    total = total + affine(i, 0.5, 1.0)
}}
if total != {expected} {{ let failed = 1 / 0 }}
"""), ("""
def affine(x: float, weight: float, bias: float) -> float:
    return x * weight + bias
""", f"""
total = 0.0
for i in range(0, {n}):
    total = total + affine(i, 0.5, 1.0)
if total != {expected}: raise AssertionError(total)
""")

    # Deliberately small recursion depth, inside U's evaluator budget.
    repeats = max(1, n // 400)
    yield "recursive", ("""
fn fib(n: int) -> int {
    if n <= 1: n
    else: fib(n - 1) + fib(n - 2)
}
""", f"""
let total = 0
for i in range(0, {repeats}) {{
    total = total + fib(12)
}}
if total != {144 * repeats} {{ let failed = 1 / 0 }}
"""), ("""
def fib(n: int) -> int:
    if n <= 1:
        return n
    return fib(n - 1) + fib(n - 2)
""", f"""
total = 0
for i in range(0, {repeats}):
    total = total + fib(12)
if total != {144 * repeats}: raise AssertionError(total)
""")


def conditional_workloads(n):
    """Check both branches of small scalar helpers without recursion."""
    def repeat(values):
        cycles, tail = divmod(n, len(values))
        return cycles * sum(values) + sum(values[:tail])

    expected = repeat([max(i - 96, 0) ** 2 for i in range(128)])
    yield "threshold", ("""
fn penalty(excess: int) -> int {
    if excess <= 0 { return 0 }
    excess * excess
}
""", f"""
let total = 0
for i in range({n}) {{ total += penalty(i % 128 - 96) }}
assert(total == {expected})
"""), ("""
def penalty(excess: int) -> int:
    if excess <= 0:
        return 0
    return excess * excess
""", f"""
total = 0
for i in range({n}):
    total += penalty(i % 128 - 96)
if total != {expected}: raise AssertionError(total)
""")

    # Powers of two make each term and the total exactly representable.
    expected = repeat([min(i / 16.0, 1.0) for i in range(64)])
    yield "clip", ("""
fn clip(score: float) -> float: if 1 < score: 1.0 else: score
""", f"""
let total = 0.0
let scale = 16.0
for i in range({n}) {{ total += clip((i % 64) / scale) }}
assert(total == {expected})
"""), ("""
def clip(score: float) -> float:
    return 1.0 if 1 < score else score
""", f"""
total = 0.0
scale = 16.0
for i in range({n}):
    total += clip((i % 64) / scale)
if total != {expected}: raise AssertionError(total)
""")


def mixed_workloads(n):
    """An array forces automatic mode to interpret the outer program."""
    expected = n * (n + 3) / 4
    yield "mixed", ("""
fn transform(x: float, scale: float, offset: float) -> float {
    x * scale + offset
}
""", f"""
let weights = [0.5, 1.0]
let scale = weights[0]
let offset = weights[1]
let total = 0.0
for i in range(0, {n}) {{
    total = total + transform(i, scale, offset)
}}
if total != {expected} {{ let failed = 1 / 0 }}
"""), ("""
def transform(x: float, scale: float, offset: float) -> float:
    return x * scale + offset
""", f"""
weights = [0.5, 1.0]
scale = weights[0]
offset = weights[1]
total = 0.0
for i in range(0, {n}):
    total = total + transform(i, scale, offset)
if total != {expected}: raise AssertionError(total)
""")


def source(engine, parts, batch):
    helpers, body = parts
    if batch is None:
        return helpers + body
    # Both halves of a timed pair warm the same function once. This keeps
    # loader, frontend, startup and first-call costs out of the difference.
    if engine == "python":
        return f"""{helpers}
def workload():
{indent(body, '    ')}
workload()
for trial in range({batch}):
    workload()
"""
    return f"""{helpers}
fn workload() {{
{indent(body, '    ')}
}}
workload()
for trial in range(0, {batch}) {{ workload() }}
"""


def child_cpu():
    import resource

    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def measure(args, directory, name, engine, parts, batch):
    command = ([sys.executable] if engine == "python" else
               [args.binary, "run", "--engine", engine])
    path = directory / f"{name}.{'py' if engine == 'python' else 'u'}"
    path.write_text(source(engine, parts, batch), encoding="utf-8")
    clock = child_cpu if args.cpu else perf_counter
    start = clock()
    subprocess.run([*command, path], check=True, cwd=directory)
    return 1000 * (clock() - start)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--size", type=int, default=100_000)
    parser.add_argument("--repeat", type=int, default=5)
    suite = parser.add_mutually_exclusive_group()
    suite.add_argument("--mixed", action="store_true", help="measure a scalar helper in an interpreted program")
    suite.add_argument("--conditional", action="store_true", help="measure conditional scalar helpers")
    parser.add_argument("--engines", nargs="+",
                        choices=["interpreter", "auto", "bytecode", "python"])
    parser.add_argument("--warm", action="store_true", help="estimate loop cost from paired batches")
    parser.add_argument("--batch", type=int, default=5, help="extra calls per warm batch")
    parser.add_argument("--cpu", action="store_true", help="use child process CPU time on Unix")
    args = parser.parse_args()
    args.binary = args.binary.resolve()
    if not args.engines:
        args.engines = ["interpreter", "auto"]
        if not args.mixed:
            args.engines.append("bytecode")
    if args.mixed and "bytecode" in args.engines:
        parser.error("the mixed program requires automatic mode or the interpreter")
    if min(args.size, args.repeat, args.batch) < 1:
        parser.error("--size, --repeat and --batch must be positive")
    if "python" in args.engines:
        print(platform.python_implementation(), platform.python_version(), sys.executable)
    mode = f"warm estimate (batch={args.batch})" if args.warm else "whole process"
    print(f"{args.binary}  size={args.size}  repeats={args.repeat}  {mode}")
    print(f"Median {'child CPU' if args.cpu else 'wall'} time in ms")
    with tempfile.TemporaryDirectory(prefix="ulang-bench-") as tmp:
        directory = Path(tmp).resolve()
        generate = mixed_workloads if args.mixed else workloads
        if args.conditional:
            generate = conditional_workloads
        cases = [("startup", ("", "0"), ("", "0")), *generate(args.size)]
        for name, u, python in cases:
            timings = {engine: [] for engine in args.engines}
            for trial in range(args.repeat + 1):
                for engine, samples in timings.items():
                    inputs = (args, directory, name, engine, python if engine == "python" else u)
                    if args.warm and name != "startup":
                        # Alternate run order so sustained temperature / load
                        # changes do not always favor one half of the pair.
                        pair = (0, args.batch) if trial % 2 else (args.batch, 0)
                        times = {n: measure(*inputs, n) for n in pair}
                        elapsed = (times[args.batch] - times[0]) / args.batch
                    else:
                        elapsed = measure(*inputs, None)
                    if trial:
                        samples.append(elapsed)
            print(f"{name:12}", *(f"{k}={median(v):8.2f}" for k, v in timings.items()), flush=True)


if __name__ == "__main__":
    main()
