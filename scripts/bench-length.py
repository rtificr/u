"""Compare repeated collection lengths in Python-enabled U CLIs.

    python scripts/bench-length.py target/release/ulang
    python scripts/bench-length.py /path/to/old/ulang /path/to/new/ulang --size 16384
    python scripts/bench-length.py target/release/ulang --engine interpreter --calls 1024

Each process prepares arrays and dictionaries of --size elements, then uses
Python's process_time_ns to time --calls queries inside U. Each case checks
its own result. The vocabulary case sees each fresh token twice and includes
the cost of updating its dictionary. The final case times the method form as
a reference. Imports, initialization and checks are outside the timed loops.
Compare two sizes to distinguish constant work from copying the collection.
"""
import argparse
import statistics
import subprocess
from pathlib import Path


def source(size, calls):
    preamble = f"""
use time
let inferred_array = [i for i in range({size})]
let typed_array: [float] = [i * 0.5 for i in range({size})]
let inferred_map = {{i: i for i in range({size})}}
let typed_map: dict<str, int> = {{str(i): i for i in range({size})}}
let tokens = [str({size} + i / 2) for i in range({calls})]
let query = len
let start = time.process_time_ns()
let total = 0
"""
    expected = size * calls
    cases = [
        ("array inferred", "len(inferred_array)", expected),
        ("array declared", "len(typed_array)", expected),
        ("map inferred", "len(inferred_map)", expected),
        ("map declared", "len(typed_map)", expected),
        ("alias", "query(typed_map)", expected),
        ("vocabulary", "typed_map.setdefault(tokens[i], len(typed_map))",
         expected + (calls // 2) * ((calls - 1) // 2)),
        ("method", "inferred_map.len()", expected),
    ]
    loops = [f"""
total = 0
start = time.process_time_ns()
for i in range({calls}) {{ total += {expression} }}
print(time.process_time_ns() - start)
assert(total == {answer})
""" for _, expression, answer in cases]
    check = f"assert(typed_map.len() == {size + (calls + 1) // 2})\n"
    return [name for name, _, _ in cases], preamble + "".join(loops) + check


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs="+")
    parser.add_argument("--engine", choices=("auto", "interpreter"), default="auto")
    parser.add_argument("--size", type=int, default=8192)
    parser.add_argument("--calls", type=int, default=128)
    parser.add_argument("--repeat", type=int, default=7)
    args = parser.parse_args()
    if min(args.size, args.calls, args.repeat) < 1:
        parser.error("--size, --calls and --repeat must be positive")
    names, program = source(args.size, args.calls)
    print(f"{args.engine}, {args.calls} calls, size {args.size}, "
          f"median CPU ms over {args.repeat} trials")
    binaries = [path.resolve() for path in args.binaries]
    samples = [[[] for _ in names] for _ in binaries]
    for index, binary in enumerate(binaries):
        print(f"  {index + 1}  {binary}")
    for trial in range(args.repeat + 1):
        order = range(len(binaries))
        for index in reversed(order) if trial % 2 else order:
            result = subprocess.run(
                [binaries[index], "run", "--engine", args.engine, "-"],
                input=program, stdout=subprocess.PIPE, text=True, check=True,
            )
            for timings, line in zip(samples[index], result.stdout.splitlines(), strict=True):
                elapsed = int(line)
                if trial:
                    timings.append(elapsed / 1_000_000)
    for case, name in enumerate(names):
        print(f"{name:16}", *(f"{statistics.median(run[case]):10.3f}" for run in samples))


if __name__ == "__main__":
    main()
