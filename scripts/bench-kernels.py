"""Time repeated U loop functions from mixed U and optionally a Python host.

    python scripts/bench-kernels.py target/release/ulang --cpu
    python scripts/bench-kernels.py target/release/ulang --cpu \
        --host-library target/release/lib_ulang.so

The CLI includes startup, checking and a Python stdlib import. The optional
host column excludes loading and compilation. Supply only a trusted local
extension built for the Python version running this script.
"""
import argparse
import importlib.util
import statistics
import subprocess
import tempfile
import time
from pathlib import Path


def cases(n):
    expected = n * (n - 1) / 4
    yield "while", """
    let total: float = 0.0
    let i: int = 0
    while i < n {
        total += i * scale
        i++
    }
    total
""", expected
    yield "range", """
    let total: float = 0.0
    for i in range(n) { total += i * scale }
    total
""", expected
    yield "branch", """
    let total: float = 0.0
    for i in range(n) {
        if i % 7 == 0 { continue }
        if i % 2 == 0 { total += i * scale } else { total -= i * scale }
    }
    total
""", sum(i * (0.5 if i % 2 == 0 else -0.5) for i in range(n) if i % 7)
    half = n // 2
    yield "early return", """
    let total: float = 0.0
    let i: int = 0
    while i < n {
        if i >= n/2 { return total }
        total += i * scale
        i++
    }
    total
""", half * (half - 1) / 4


def load_host(path):
    spec = importlib.util.spec_from_file_location("_ulang", path.resolve())
    if spec is None:
        raise ValueError(f"expected a compatible Python extension at {path}")
    native = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(native)
    return native


def child_cpu():
    import resource
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def sample(repeat, clock, run):
    run()  # discard one warm-up
    times = []
    for _ in range(repeat):
        start = clock()
        run()
        times.append(clock() - start)
    return statistics.median(times) * 1000


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--host-library", type=Path)
    parser.add_argument("--size", type=int, default=512)
    parser.add_argument("--calls", type=int, default=128)
    parser.add_argument("--repeat", type=int, default=7)
    parser.add_argument("--cpu", action="store_true", help="Use process CPU time on Unix")
    parser.add_argument("--no-import", action="store_true",
                        help="Use a U array alone to force the outer interpreter")
    args = parser.parse_args()
    if min(args.size, args.calls, args.repeat) <= 0:
        parser.error("--size, --calls and --repeat must be positive")
    cli = args.cli.resolve()
    host = load_host(args.host_library) if args.host_library else None
    cli_clock = child_cpu if args.cpu else time.perf_counter
    host_clock = time.process_time if args.cpu else time.perf_counter
    kind = "CPU" if args.cpu else "wall"
    preamble = "pub let weight = 0.5" if args.no_import else (
        "use math\npub let weight = math.sqrt(0.25)"
    )
    print(f"{cli.name}, {args.calls} calls × {args.size} rows, median {kind} ms "
          f"over {args.repeat} trials")
    print("workload         auto CLI  interp CLI" + ("  warm host" if host else ""))
    with tempfile.TemporaryDirectory(prefix="u-kernels-") as directory:
        path = Path(directory) / "bench.u"
        for name, body, expected in cases(args.size):
            definition = f"{preamble}\npub fn compute(n:int, scale:float)->float {{{body}}}\n"
            answer = expected * args.calls
            path.write_text(definition + f"""
let weights = [weight]
let total = 0.0
for rep in range({args.calls}) {{ total += compute({args.size}, weights[0]) }}
assert(total == {answer})
""", encoding="utf-8")
            times = []
            for mode in ("auto", "interpreter"):
                command = [cli, "run", "--engine", mode, path]
                times.append(sample(args.repeat, cli_clock, lambda: subprocess.run(
                    command, check=True, cwd=directory)))
            if host:
                with host.compile(definition, filename=path.with_name("host.u")) as module:
                    compute, weight = module.compute, module.weight

                    def run_host():
                        total = sum(compute(args.size, weight) for _ in range(args.calls))
                        if total != answer:
                            raise AssertionError((name, total, answer))

                    times.append(sample(args.repeat, host_clock, run_host))
            print(f"{name:14}", *(f"{ms:10.3f}" for ms in times), flush=True)


if __name__ == "__main__":
    main()

