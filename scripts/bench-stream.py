"""Check and time token packing through the installed U wheel. No downloads."""

import argparse
from itertools import permutations
import json
from pathlib import Path
import platform
import random
from statistics import median, quantiles
import time

import ulang


WINDOWS = Path(__file__).resolve().parents[1] / "examples/python-host/windows.u"
SEED = 71
WIDTHS = (8, 64, 512)

# Freeze the previous implementation so both U variants use the same runtime.
ORIGINAL = """# Stream token IDs across document boundaries. A real token can equal pad.
pub fn* pack(documents: Iterator<[int]>, width: int, pad: int = 0) -> Iterator<([int], [bool])> {
    assert(width > 0, "Window width must be positive")
    let ids: [int] = []
    let mask: [bool] = []
    for document in documents {
        for token in document {
            ids.append(token)
            mask.append(true)
            if ids.len() == width {
                yield ids, mask
                ids.clear()
                mask.clear()
            }
        }
    }
    if ids.isEmpty() { return }
    while ids.len() < width {
        ids.append(pad)
        mask.append(false)
    }
    yield ids, mask
}
"""


def python_pack(documents, width, pad=0):
    """Independent streaming reference using ordinary Python lists."""
    if width <= 0:
        raise ValueError("width must be positive")
    ids = []
    for document in documents:
        for token in document:
            ids.append(token)
            if len(ids) == width:
                yield ids, [True] * width
                ids = []
    if ids:
        missing = width - len(ids)
        yield ids + [pad] * missing, [True] * len(ids) + [False] * missing


def check_stream(pack):
    """Check pull order, snapshot independence and terminal errors outside timing."""
    if list(pack(iter([[], []]), 2**63 - 1)):
        raise AssertionError("empty documents should yield no windows")
    if list(pack(iter([[7], [], [0, 7]]), 4, 7)) != [([7, 0, 7, 7], [True, True, True, False])]:
        raise AssertionError("the mask must distinguish real tokens equal to the pad ID")

    reads = []
    failure = LookupError("missing document")

    def source():
        reads.append(1)
        yield [0, 1, 2, 3, 4]
        reads.append(2)
        raise failure

    rows = pack(source(), 2)
    if reads:
        raise AssertionError("source read before the first pull")
    first = next(rows)
    if first != ([0, 1], [True, True]) or reads != [1]:
        raise AssertionError("wrong first window or premature read")
    first[0].clear()
    first[1].clear()
    if next(rows) != ([2, 3], [True, True]) or reads != [1]:
        raise AssertionError("shared window storage or premature read")
    try:
        next(rows)
    except LookupError as error:
        if error is not failure or list(rows):
            raise AssertionError("source failure changed or left a live cursor")
    else:
        raise AssertionError("source failure lost behind a partial window")

    check_error(pack, [], 0, "width must be positive")
    check_error(pack, [["bad"]], 1, "expected int")


def check_error(pack, documents, width, message):
    rows = pack(iter(documents), width)
    try:
        next(rows)
    except ulang.RuntimeError as error:
        if message not in str(error) or list(rows):
            raise AssertionError("unexpected error or a live cursor after failure")
    else:
        raise AssertionError(f"missing error for {message}")


def measure(packers, documents, width, rounds):
    """Use each possible order twice in a full run to balance timer position."""
    expected = list(python_pack(iter(documents), width))
    samples = {name: [] for name in packers}
    orders = list(permutations(packers))
    for trial in range(-1, rounds):
        for name in orders[trial % len(orders)]:
            pack = packers[name]
            source = iter(documents)
            start = time.process_time_ns()
            rows = list(pack(source, width))
            elapsed = time.process_time_ns() - start
            if rows != expected or any(
                any(type(token) is not int for token in ids)
                or any(type(flag) is not bool for flag in mask)
                for ids, mask in rows
            ):
                raise AssertionError(f"{name} returned incorrect windows at width {width}")
            del rows  # Release the previous output before the next timer starts.
            if trial >= 0:
                samples[name].append(elapsed)
    return samples


def ratio(left, right):
    values = [a / b for a, b in zip(left, right, strict=True)]
    q1, mid, q3 = quantiles(values, n=4, method="inclusive")
    return f"{mid:.2f} ({q1:.2f}–{q3:.2f})"


def summary(report):
    print(f"U {report['ulang']} | CPython {report['python']} | {report['platform']}")
    print(f"Checked all windows and masks for {report['tokens']} tokens in {report['documents']} documents.")
    if report["extra_functions"]:
        print(f"Each U module also defines {report['extra_functions']} unused functions after its packer.")
    if report["rounds"] == 1:
        print("Short correctness run. Use a full run on an idle CPU for timings.")
        return
    print(f"Median CPU µs per input token over {report['rounds']} rounds and paired ratios (IQR)")
    print("Width   Original U   Batched U   Python   Original/Batched    Batched/Python")
    unit = report["tokens"] * 1000
    for width, samples in report["times_ns"].items():
        old, new, py = (samples[key] for key in ("original", "batched", "python"))
        print(f"{width:>5} {median(old)/unit:>12.3f} {median(new)/unit:>11.3f} {median(py)/unit:>8.3f}"
              f"   {ratio(old, new):<19} {ratio(new, py)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--quick", action="store_true", help="Run short correctness checks")
    parser.add_argument("--json", action="store_true", help="Print raw CPU nanoseconds per pass")
    parser.add_argument("--seed", type=int, default=SEED, help="Select reproducible input IDs")
    parser.add_argument("--extra-functions", type=int, default=0,
                        help="Append 0 to 1024 unused declarations to each U module")
    args = parser.parse_args()
    if not 0 <= args.extra_functions <= 1024:
        parser.error("--extra-functions must be between 0 and 1024")
    rounds, size = (1, 1023) if args.quick else (12, 8191)
    rng = random.Random(args.seed)
    tokens = [rng.randrange(10_000) for _ in range(size)]
    documents = [tokens[i:i + 97] for i in range(0, size, 97)]
    suffix = "".join(
        f"\npub fn unused_{n}(x: int) -> int: x\n" for n in range(args.extra_functions)
    )
    with (
        ulang.compile(ORIGINAL + suffix) as baseline,
        (ulang.compile(WINDOWS.read_text(encoding="utf-8") + suffix, filename=WINDOWS)
         if suffix else ulang.load(WINDOWS)) as current,
    ):
        check_stream(baseline.pack)
        check_stream(current.pack)
        # Only the new version can reject a huge padded result in constant space.
        check_error(current.pack, [[1]], 2**63 - 1, "sequence result exceeds")
        packers = {"original": baseline.pack, "batched": current.pack, "python": python_pack}
        times = {w: measure(packers, documents, w, rounds) for w in WIDTHS}
    report = {
        "python": platform.python_version(), "ulang": ulang.__version__,
        "platform": platform.platform(), "seed": args.seed, "tokens": size,
        "extra_functions": args.extra_functions,
        "documents": len(documents), "rounds": rounds, "times_ns": times,
    }
    if args.json:
        print(json.dumps(report))
    else:
        summary(report)


if __name__ == "__main__":
    main()
