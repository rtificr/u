"""Compare warmed local U exports and equivalent native CPython functions.

No import, compile, bulk input conversion or collection result conversion
occurs inside a timer. See docs/benchmarks-python.md for measurement details.
"""

import argparse
from contextlib import ExitStack
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import platform
import random
from statistics import median, quantiles
import sys
from time import get_clock_info, process_time_ns
from textwrap import dedent, indent
from typing import Callable

import ulang
import ulang._ulang

ROOT = Path(__file__).resolve().parent


@dataclass(frozen=True)
class Case:
    name: str
    u_body: str  # statements ending in a local named 'out'
    py_body: str
    result: str = "int"
    u_setup: str = ""
    py_setup: str = ""
    digest: str | None = None  # None means return the entire scalar
    py_digest: str | None = None
    argument: str = "int"
    calls: int = 1

    def sources(self):
        """The full and timed entry points differ only in the final expression."""
        u = [self.u_setup]
        py = [self.py_setup]
        for name in ("run", "full"):
            # Scalar cases need just one entry point.
            if name == "full" and self.digest is None:
                continue
            reduced = name == "run" and self.digest is not None
            u_expr = self.digest if reduced else "out"
            py_expr = (self.py_digest or self.digest) if reduced else "out"
            result = "int" if reduced else self.result
            u.append(
                f"pub fn {name}(n:{self.argument}) -> {result} {{\n"
                + indent(dedent(self.u_body).strip(), "    ") + "\n"
                + f"    {u_expr}\n}}"
            )
            py.append(
                f"def {name}(n):\n"
                + indent(dedent(self.py_body).strip(), "    ") + "\n"
                + f"    return {py_expr}"
            )
        return "\n".join(u) + "\n", "\n".join(py) + "\n"


def workloads(size):
    # Keep all integers inside i64. Binary fractions are exactly representable.
    yield Case("scalar_call", "let out = n", "out = n", calls=256)
    for suffix, annotation, initial in [
        ("int", "int", "let out: int = 0"),
        ("any", "any", "let out = 0"),
    ]:
        yield Case(
            f"integer_loop_{suffix}",
            initial + "\nfor i in range(n) { out += i * 3 + 1 }",
            "out = 0\nfor i in range(n):\n    out += i * 3 + 1",
            result=annotation,
            argument=annotation,
        )

    yield Case(
        "while_loop_int",
        """let out: int = 0
let i: int = 0
while i < n {
    out += i
    i += 1
}""",
        """out = 0
i = 0
while i < n:
    out += i
    i += 1""",
    )
    for name, expression, u_setup, py_setup in [
        ("float_loop", "i * 0.5 + 1.0", "", ""),
        ("float_helper", "affine(i)",
         "fn affine(i:int) -> float: i * 0.5 + 1.0",
         "def affine(i):\n    return i * 0.5 + 1.0"),
    ]:
        yield Case(
            name,
            f"let out: float = 0.0\nfor i in range(n) {{ out += {expression} }}",
            f"out = 0.0\nfor i in range(n):\n    out += {expression}",
            result="float", u_setup=u_setup, py_setup=py_setup,
        )

    yield Case(
        "append_list",
        "let out: [int] = []\nfor i in range(n) { out.append(i * i) }",
        "out = []\nfor i in range(n):\n    out.append(i * i)",
        result="[int]", digest="out.len()", py_digest="len(out)",
    )
    yield Case(
        "list_comprehension",
        "let out = [i * i for i in range(n)]",
        "out = [i * i for i in range(n)]",
        result="[int]", digest="out.len()", py_digest="len(out)",
    )
    yield Case(
        "repeat_mask",
        "let out = [true] * n", "out = [True] * n",
        result="[bool]", digest="out.len()", py_digest="len(out)",
    )

    yield Case(
        "generator_sum",
        "let out = sum(i * i for i in range(n) if i % 3 != 0)",
        "out = sum(i * i for i in range(n) if i % 3 != 0)",
    )
    yield Case(
        "map_filter_sum",
        "let out = sum(map(|i| i * i, filter(|i| i % 3 != 0, range(n))))",
        "out = sum(map(lambda i: i * i, filter(lambda i: i % 3 != 0, range(n))))",
    )
    yield Case(
        "captured_map_filter",
        "let cut = n // 3\nlet out = sum(map(|i| (i - cut) * (i - cut), filter(|i| i > cut, range(n))))",
        "cut = n // 3\nout = sum(map(lambda i: (i - cut) * (i - cut), filter(lambda i: i > cut, range(n))))",
    )

    # Reuse a materialized list local to each language. No argument conversion.
    xs = f"[(i % 257 - 128) * 0.25 for i in range({size})]"
    ys = f"[(i % 113 - 56) * 0.125 for i in range({size})]"
    for name, u_expr, py_expr in [
        ("dot_index", "sum(xs[i] * ys[i] for i in range(n))",
         "sum(xs[i] * ys[i] for i in range(n))"),
        ("dot_zip", "sum(x * y for x, y in zip(xs, ys))",
         "sum(x * y for x, y in zip(xs, ys))"),
    ]:
        yield Case(
            name, f"let out = {u_expr}", f"out = {py_expr}", result="float",
            u_setup=f"let xs = {xs}\nlet ys = {ys}",
            py_setup=f"xs = {xs}\nys = {ys}",
        )

    records = f"[(i, (i * 71 + i * i % 173) % 127) for i in range({size})]"
    yield Case(
        "sort_by_field",
        "let out = sorted(rows, key: |row| row[1], reverse: true)",
        "out = sorted(rows, key=lambda row: row[1], reverse=True)",
        result="[(int, int)]",
        u_setup=f"let rows = {records}", py_setup=f"rows = {records}",
        digest="out[0][0] + out[-1][0]",
    )

    # Source text is constructed once and embedded identically. Both languages
    # reuse pre-split tokens except in cases explicitly timing the split.
    tokens = [f"token{(i * 71 + i * i % 173) % 337:03}" for i in range(size)]
    corpus = json.dumps(" ".join(tokens))
    yield Case(
        "split_words",
        "let out = corpus.split()", "out = corpus.split()", result="[str]",
        u_setup=f"let corpus = {corpus}", py_setup=f"corpus = {corpus}",
        digest="out.len()", py_digest="len(out)",
    )
    for name, source, setup in [
        ("word_frequency", "words", f"words = {corpus}.split()"),
        ("split_and_count", "corpus.split()", f"corpus = {corpus}"),
    ]:
        yield Case(
            name,
            "let out: dict<str, int> = {}\nfor word in " + source + " { out[word] = out.get(word, 0) + 1 }",
            "out = {}\nfor word in " + source + ":\n    out[word] = out.get(word, 0) + 1",
            result="dict<str, int>",
            u_setup="let " + setup, py_setup=setup,
            digest='out.len() + out["token000"]', py_digest='len(out) + out["token000"]',
        )
    yield Case(
        "vocabulary_ids",
        "let vocab: dict<str, int> = {}\nlet out = [vocab.setdefault(word, vocab.len()) for word in words]",
        "vocab = {}\nout = [vocab.setdefault(word, len(vocab)) for word in words]",
        result="[int]",
        u_setup=f"let words = {corpus}.split()", py_setup=f"words = {corpus}.split()",
        digest="out[0] + out[n // 2] + out[-1]",
    )
    names = ["  Snow Fox  ", "ÉLAN\t", "  Polar Bear", "  Zoë ", "RéSUMÉ  ", "  RED  PANDA", "Goat"]
    labels = json.dumps("\n".join(names[i % len(names)] for i in range(size)), ensure_ascii=False)
    clean = '[s.strip().lower().replace(" ", "_") for s in labels]'
    yield Case(
        "normalize_labels",
        f"let out = {clean}", f"out = {clean}", result="[str]",
        u_setup=f"let labels = {labels}.splitlines()", py_setup=f"labels = {labels}.splitlines()",
        digest="out.len()", py_digest="len(out)",
    )


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def identical(u, py):
    """Check scalar types and values, item order and all container elements."""
    if type(u) is not type(py):
        return False
    if type(py) is dict:
        return identical(list(u.items()), list(py.items()))
    if type(py) in (tuple, list):
        return len(u) == len(py) and all(
            identical(x, y) for x, y in zip(u, py, strict=True)
        )
    if type(py) is float:
        return u.hex() == py.hex()
    return u == py


def require_equal(name, u, py):
    if not identical(u, py):
        raise AssertionError(f"{name}: U {repr(u)[:100]} != Python {repr(py)[:100]}")


@dataclass
class Run:
    case: Case
    u: Callable
    py: Callable
    full_u: Callable
    full_py: Callable
    expected: int | float

    def check(self, size):
        require_equal(self.case.name, self.u(size), self.expected)
        require_equal(self.case.name, self.py(size), self.expected)
        require_equal(self.case.name, self.full_u(size), self.full_py(size))


def prepare(case: Case, size, stack):
    u_src, py_src = case.sources()
    namespace = {}
    # Fixed local templates from workloads(). The only substitutions come from
    # checked integers and deterministic data, never from user-provided code.
    exec(compile(py_src, f"<{case.name}>", "exec"), namespace)
    module = stack.enter_context(ulang.compile(u_src, filename=str(ROOT / f"{case.name}.u")))
    u_entry = module.run
    py_entry = namespace["run"]
    result = Run(
        case, u_entry, py_entry, getattr(module, "full", u_entry),
        namespace.get("full", py_entry), py_entry(size),
    )
    result.check(size)
    return result


def sample(fn, n, calls):
    if calls == 1:
        begin = process_time_ns()
        answer = fn(n)
        elapsed = process_time_ns() - begin
    else:
        # Batched cases use the same timed dispatch loop on both sides.
        begin = process_time_ns()
        for _ in range(calls):
            answer = fn(n)
        elapsed = process_time_ns() - begin
    if elapsed < 0:
        raise RuntimeError("Process CPU clock moved backwards")
    return elapsed, answer


def measure(runs, size, pairs, warmups, seed):
    rng = random.Random(seed)
    first = {r.case.name: rng.choice([True, False]) for r in runs}
    samples = {r.case.name: [] for r in runs}
    calls = {r.case.name: r.case.calls for r in runs}
    tick_ns = max(1, round(get_clock_info("process_time").resolution * 1_000_000_000))
    pending = list(runs)
    while pending:
        retry = set()
        for trial in range(-warmups, pairs):
            rng.shuffle(pending)
            for run in pending:
                name = run.case.name
                if name in retry:
                    continue
                u_first = first[name] ^ bool(trial % 2)
                a, b = (run.u, run.py) if u_first else (run.py, run.u)
                ta, result_a = sample(a, size, calls[name])
                tb, result_b = sample(b, size, calls[name])
                require_equal(name, result_a, run.expected)
                require_equal(name, result_b, run.expected)
                if min(ta, tb) < 8 * tick_ns:
                    # Repeat the whole case so every pair has the same batch
                    # size and no short samples are selectively discarded.
                    if calls[name] >= 65_536:
                        raise RuntimeError(f"{name}: insufficient process CPU clock resolution")
                    calls[name] *= 2
                    samples[name].clear()
                    retry.add(name)
                elif trial >= 0:
                    u_ns, py_ns = (ta, tb) if u_first else (tb, ta)
                    samples[name].append({"u_ns": u_ns, "py_ns": py_ns, "u_first": u_first})
        pending = [r for r in pending if r.case.name in retry]
    for run in runs:
        run.check(size)
    return samples, calls


def summarize(samples, calls):
    ratios = [s["u_ns"] / s["py_ns"] for s in samples]
    q1, mid, q3 = quantiles(ratios, n=4, method="inclusive")
    u = median(s["u_ns"] for s in samples) / calls
    py = median(s["py_ns"] for s in samples) / calls
    return {
        "u_median_ns": u, "py_median_ns": py,
        "u_over_py": mid, "q1": q1, "q3": q3,
        "py_wins": sum(v > 1 for v in ratios),
        "u_wins": sum(v < 1 for v in ratios),
        "paired_extra_ns": median(s["u_ns"] - s["py_ns"] for s in samples) / calls,
    }


def describe(report):
    print(f'U {report["u"]} | CPython {report["python"]} | {report["size"]} input items')
    print(f'{report["pairs"]} pairs after {report["warmups"]} warmups, process CPU ns')
    print(f'Checked {len(report["cases"])} cases, including full collection contents and order.')
    if report["quick"]:
        print("Quick correctness check only. Use a full run to report timings.")
        return
    print("                                          paired U/Python time ratio")
    print(f'{"case":23} {"U µs/call":>10} {"Py µs/call":>11}    median [Q1, Q3]         Python wins')
    for name, row in report["cases"].items():
        s = row["stats"]
        print(f'{name:23} {s["u_median_ns"] / 1000:10.3f} {s["py_median_ns"] / 1000:11.3f}'
              f'    {s["u_over_py"]:6.2f} [{s["q1"]:6.2f}, {s["q3"]:6.2f}]'
              f'       {s["py_wins"]:2}/{report["pairs"]}')
    print("Above 1 means U took longer. Batched timings include matched Python dispatch loops.")
    print("Calls per timer for batched cases:", ", ".join(
        f"{name}={row['calls_per_timer']}" for name, row in report["cases"].items()
        if row["calls_per_timer"] > 1
    ) or "none")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--quick", action="store_true", help="127 input items and 2 measured pairs")
    parser.add_argument("--size", type=int, help="Input size from 1 to 65536, default 8192")
    parser.add_argument("--pairs", type=int, help="Positive even number, default 12")
    parser.add_argument("--warmups", type=int, default=2)
    parser.add_argument("--seed", type=int, default=71, help="Workload order and initial pair orientation")
    parser.add_argument("--case", action="append", dest="cases", choices=[c.name for c in workloads(1)])
    parser.add_argument("--json", action="store_true", help="Print raw paired timings as JSON")
    args = parser.parse_args()
    if args.quick and (args.size is not None or args.pairs is not None):
        parser.error("--quick cannot be combined with --pairs or --size")
    size = 127 if args.quick else args.size if args.size is not None else 8192
    pairs = 2 if args.quick else args.pairs if args.pairs is not None else 12
    if not 1 <= size <= 65536 or pairs < 2 or pairs % 2 or args.warmups < 1:
        parser.error("need 1..65536 items, an even number of pairs >=2, and >=1 warmup")
    if platform.python_implementation() != "CPython":
        parser.error("use CPython for this comparison")
    module_path = Path(ulang._ulang.__file__).resolve()
    report = {
        "schema": 1,
        "python": platform.python_version(),
        "python_details": sys.version,
        "u": ulang.__version__,
        "host_sha256": sha(module_path),
        "affinity": sorted(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else None,
        "clock": get_clock_info("process_time").implementation,
        "code_sha256": sha(__file__),
        "quick": args.quick, "size": size, "seed": args.seed,
        "pairs": pairs, "warmups": args.warmups,
    }
    cases = [c for c in workloads(size) if not args.cases or c.name in args.cases]
    with ExitStack() as stack:
        runs = [prepare(c, size, stack) for c in cases]
        measured, calls = measure(runs, size, pairs, args.warmups, args.seed)
        reference = {r.case.name: r.expected for r in runs}
    report["cases"] = {
        c.name: {
            "calls_per_timer": calls[c.name], "expected_scalar": reference[c.name],
            "stats": summarize(measured[c.name], calls[c.name]), "samples": measured[c.name],
        } for c in cases
    }
    if args.json:
        print(json.dumps(report))
    else:
        describe(report)


if __name__ == "__main__":
    main()
