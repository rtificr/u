"""Measure interpreted loops, comprehensions and cursor snapshots in U.

    python scripts/bench-iter.py target/release/ulang
    python scripts/bench-iter.py /path/to/old/ulang /path/to/new/ulang --cpu
    python scripts/bench-iter.py target/release/ulang --pipelines --size 65536 --cpu

Each sample includes CLI startup and type checking. Every program checks its
result. The programs intentionally exercise the interpreter even in auto mode.
"""
import argparse
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def programs(n):
    total = n * (n - 1) // 2
    yield "cursor", f"""
let data = [0]
for i in range({n}) {{ () }}
assert(data[0] == 0)
"""
    yield "affine", f"""
fn transform(x:float, scale:float, bias:float)->float {{ x*scale + bias }}
let weights = [0.5, 1.0]
let scale = weights[0]
let bias = weights[1]
let total = 0.0
for i in range({n}) {{ total += transform(i, scale, bias) }}
assert(total == {total * 0.5 + n})
"""
    yield "filter", f"""
let data = [i*2 for i in range({n}) if i%2 == 0]
assert(len(data) == {(n + 1) // 2})
assert(data[0] == 0)
assert(data[len(data)-1] == {4 * ((n - 1) // 2)})
"""
    yield "stream", f"""
let data = (i*2 for i in range({n}) if i%2 == 0)
assert(sum(data) == {2 * ((n + 1) // 2) * ((n - 1) // 2)})
"""
    yield "enumerate", f"""
let total = 0
for (i, x) in enumerate(range({n})) {{ total += x + i }}
assert(total == {2 * total})
"""
    yield "zip", f"""
let total = 0
for (x, y) in zip(range({n}), range(1, {n+1})) {{ total += x + y }}
assert(total == {2 * total + n})
"""
    # Open batches repeatedly and read a prefix. This concentrates the cost
    # of snapshotting a borrowed input, including the copies made by iter().
    batches = max(1, n // 128)
    yield "batch prefixes", f"""
let data = [[i,i+1,i+2] for i in range(128)]
let total = 0
for batch in range({batches}) {{
    for row in iter(data) {{ total += row[0] + row[2]; break }}
}}
assert(total == {2 * batches})
assert(data[0][2] == 2)
"""
    yield "temporary rows", temporary_rows(n)


def temporary_rows(n):
    return f"""
let total = 0
for (x, y) in [[i,i+1] for i in range({n})] {{ total += x + y }}
assert(total == {n * n})
"""


def row_programs(n):
    """Compare a scalar result with eager arrays and lazy tuples of features."""
    width = min(500, n)
    batches = n // width
    print(f"feature batches, width={width}, batches={batches}, rows={width * batches}")
    # Powers of two make both the features and the reference sum exact.
    # Check every field in every batch with the same weighted combination.
    expected = batches * sum(2*x + x*x + 4*(x/2 + 1) for x in (i/4 for i in range(width)))
    for name, body in [
        ("scalar control", "total += sum(2*x + x*x + 4*(x*scale+bias) for x in data)"),
        ("eager features", """let rows = [[x, x*x, x*scale+bias] for x in data]
    total += sum(2*v + square + 4*shift for v, square, shift in rows)"""),
        ("lazy features", """let rows = ((x, x*x, x*scale+bias) for x in data)
    total += sum(2*v + square + 4*shift for v, square, shift in rows)"""),
    ]:
        yield name, f"""
let data = [i * 0.25 for i in range({width})]
let scale = 0.5
let bias = 1.0
let total = 0.0
for batch in range({batches}) {{
    {body}
}}
assert(total == {expected})
"""
    # Same position/token layout as the pocket model, without a Python import.
    pairs = sum((i + 1) * (i % 17 + 3) for i in range(width))
    yield "position rows", f"""
let data = [i % 17 for i in range({width})]
let total = 0
for batch in range({batches}) {{
    let tokens = [[i, tag] for i, tag in enumerate(data)]
    total += sum((pos+1)*(item+3) for pos, item in tokens)
}}
assert(total == {batches * pairs})
"""
    yield "temporary rows", temporary_rows(n)


def array_programs(n):
    """Repeat over a fixed batch to separate iteration from data generation."""
    width = min(512, n)
    batches = max(1, n // width)
    series = width * (width - 1) // 2
    squares = series * (2 * width - 1) // 3
    dot = batches * (squares / 8 + series / 4)
    examples = (
        ("length", "total += len(x)", batches * width),
        ("sum", "total += sum(x)", batches * series / 4),
        ("maximum", "total += max(x)", batches * (width - 1) / 4),
        ("row iteration", "for v in x { total += v }", batches * series / 4),
        ("dot indexed", "for i in range(x.len()) { total += x[i]*y[i] }", dot),
        ("dot zipped", "for (a,b) in zip(x,y) { total += a*b }", dot),
        ("dot stream", "total += sum((a*b for (a,b) in zip(x,y)))", dot),
        ("affine map", "total += sum([v*2.0+1.0 for v in x])",
         batches * (series / 2 + width)),
        ("helper map", "total += sum([affine(v,scale,bias) for v in x])",
         batches * (series / 2 + width)),
        ("helper stream", "total += sum(affine(v,scale,bias) for v in x if keep(v))",
         batches * (series / 2 + width - sum(i / 2 + 1 for i in range(min(width, 4))))),
        ("captured map", "total += sum([v*scale+bias for v in x])",
         batches * (series / 2 + width)),
        ("signed stream", "total += sum(-v*scale for v in x if v >= bias)",
         -batches * (series - sum(range(min(width, 4)))) / 2),
    )
    print(f"float arrays, width={width}, batches={batches}")
    for name, body, expected in examples:
        yield name, f"""
fn affine(v:float, scale:float, bias:float)->float: v*scale+bias
fn keep(v:float)->bool: v>=1.0
let x = [i*0.25 for i in range({width})]
let y = [i*0.5+1.0 for i in range({width})]
let scale = 2.0
let bias = 1.0
let total = 0.0
for batch in range({batches}) {{ {body} }}
assert(total == {expected})
"""


def pipeline_programs(n):
    """Whole-process scalar maps and reductions, including a Python reference."""
    width = min(512, n)
    batches = n // width
    data = [(i % 128 - 64) * 0.25 for i in range(width)]
    print(f"numeric pipelines, width={width}, batches={batches}, rows={width * batches}")
    relu = ("if x>0.0:x else:0.0", "x if x>0.0 else 0.0", lambda x: max(0.0, x))
    for name, mode, (u, py, reference) in [
        ("affine control", "array", ("x*2.0+1.0", "x*2.0+1.0", lambda x: x*2.0+1.0)),
        ("inline ReLU", "inline", relu),
        ("ReLU array", "array", relu),
        ("ReLU generator", "generator", relu),
        ("ReLU loop", "loop", relu),
        ("clipped array", "array", (
            "if x>2.0:2.0 else if x < -2.0:-2.0 else:x",
            "2.0 if x>2.0 else (-2.0 if x < -2.0 else x)",
            lambda x: min(2.0, max(-2.0, x)))),
        ("piecewise loss", "generator", (
            "if x>=1.0:2.0*x-1.0 else if x <= -1.0:-2.0*x-1.0 else:x*x",
            "2.0*x-1.0 if x>=1.0 else (-2.0*x-1.0 if x <= -1.0 else x*x)",
            lambda x: 2*abs(x)-1 if abs(x)>=1 else x*x)),
    ]:
        # Quarter-step inputs make the reference sums exact in both engines.
        expected = batches * sum(reference(x) for x in data)
        u_helper = f"fn apply(x:float)->float: {u}"
        py_helper = f"def apply(x:float)->float: return {py}"
        if mode == "inline":
            u_helper = py_helper = ""
            u_body = f"total += sum([({u}) for x in data])"
            py_body = f"total += sum([({py}) for x in data])"
        elif mode == "loop":
            u_body = "for x in data { total += apply(x) }"
            py_body = "for x in data: total += apply(x)"
        elif mode == "array":
            u_body = py_body = "total += sum([apply(x) for x in data])"
        else:
            u_body = py_body = "total += sum(apply(x) for x in data)"
        yield name, f"""
{u_helper}
fn work() {{
    let data = [(i%128-64)*0.25 for i in range({width})]
    let total = 0.0
    for batch in range({batches}) {{ {u_body} }}
    assert(total == {expected})
}}
work()
""", f"""
{py_helper}
def work():
    data = [(i%128-64)*0.25 for i in range({width})]
    total = 0.0
    for batch in range({batches}):
        {py_body}
    if total != {expected}: raise AssertionError(total)
work()
"""


def reduction_programs(n):
    """Time ordered reductions, bounded predicates and reusable row batches."""
    lo = n // 4
    hi = 3 * n // 4
    total = n * (n - 1) // 2
    width = min(500, n)
    batches = n // width
    yield "sum range", f"assert(sum(range({n})) == {total})"
    yield "sum stepped", f"assert(sum(range({n}, 0, -2), 0.5) == {sum(range(n, 0, -2)) + 0.5})"
    yield "interval count", f"""
let lo = {lo}
let hi = {hi}
assert(sum(1 for x in range({n}) if lo <= x < hi) == {hi - lo})
"""
    yield "lazy disjunction", f"""
assert(all_of(x == 0 || {n}/x >= 1 for x in range({n})))
"""
    yield "lazy conjunction", f"""
assert(!any_of(x != 0 && {n}/x < 1 for x in range({n})))
"""
    yield "row pairs", f"""
let rows = [[x, x+1] for x in range({width})]
let total = 0
for batch in range({batches}) {{
    for (x, y) in rows {{ total += x+y }}
}}
assert(total == {batches * width * width})
"""
    yield "row filter", f"""
let rows = [[x, x+1] for x in range({width})]
let total = 0
for batch in range({batches}) {{
    total += sum(y for (x, y) in rows if {width // 4} <= x < {3 * width // 4})
}}
assert(total == {batches * sum(range(width // 4 + 1, 3 * width // 4 + 1))})
"""
    yield "bool rows", f"""
let yes = [i >= 0 for i in range({width})]
let no = [i < 0 for i in range({width})]
for batch in range({batches}) {{ assert(all_of(yes) && !any_of(no)) }}
"""


def call_programs(n):
    """Measure ordinary U dispatch without host imports or tensor computation."""
    setup = """
class Layer {
    let weight:float = 0.5
    fn project(x:float, offset:float=1.0)->float: x*self.weight + offset
}
fn affine(x:float, w:float, b:float)->float: x*w+b
fn dynamic(x:any, w:any, b:any)->any: x*w+b
let layer=Layer()
let weight=layer.weight
let project=layer.project
"""
    for name, expr in [
        ("positional", "affine(3.0, weight, 1.0)"),
        ("named", "affine(b:1.0, w:weight, x:3.0)"),
        ("dynamic", "dynamic(3.0, weight, 1.0)"),
        ("bound method", "project(3.0, 1.0)"),
        ("method", "layer.project(3.0, 1.0)"),
        ("default", "layer.project(3.0)"),
        ("named method", "layer.project(x:3.0, offset:1.0)"),
    ]:
        yield name, setup + f"""
let total=0.0
for i in range({n}) {{ total += {expr} }}
assert(total == {2.5*n})
"""


def producer_programs(n):
    """Compare lazy U producers. Include state, delegation and a filter."""
    total = n * (n - 1) // 2
    yield "expression", f"""
assert(sum(x+1 for x in range({n})) == {total + n})
"""
    yield "delegated", f"""
fn* ids(n:int)->Iterator<int> {{yield from range(n)}}
assert(sum(ids({n})) == {total})
"""
    yield "mapped", f"""
fn* shift(n:int)->Iterator<int> {{
    for x in range(n) {{ yield x+1 }}
}}
assert(sum(shift({n})) == {total + n})
"""
    yield "stateful", f"""
fn* running(n:int)->Iterator<int> {{
    let total=0
    for x in range(n) {{
        total+=x
        yield total
    }}
}}
assert(sum(running({n})) == {n*(n-1)*(n+1)//6})
"""
    yield "filtered", f"""
fn* select(n:int)->Iterator<int> {{
    for x in range(n) {{
        if x%2==0 {{ continue }}
        yield x*2
    }}
}}
assert(sum(select({n})) == {2*(n//2)**2})
"""


def child_cpu():
    import resource
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", nargs="+", type=Path)
    parser.add_argument("--engine", choices=("auto", "interpreter"), default="auto")
    parser.add_argument("--size", type=int, default=50_000)
    parser.add_argument("--repeat", type=int, default=5)
    parser.add_argument("--cpu", action="store_true", help="Use process CPU time on Unix")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--arrays", dest="cases", action="store_const", const=array_programs,
                       help="Measure repeated float batches")
    group.add_argument("--reductions", dest="cases", action="store_const", const=reduction_programs,
                       help="Measure reductions, predicates and array rows")
    group.add_argument("--rows", dest="cases", action="store_const", const=row_programs,
                       help="Measure construction and consumption of feature rows")
    group.add_argument("--producers", dest="cases", action="store_const", const=producer_programs,
                       help="Measure lazy U generator functions and expressions")
    group.add_argument("--calls", dest="cases", action="store_const", const=call_programs,
                       help="Measure ordinary function and method dispatch")
    group.add_argument("--pipelines", dest="cases", action="store_const", const=pipeline_programs,
                       help="Compare typed numeric pipelines with Python")
    parser.set_defaults(cases=programs)
    args = parser.parse_args()
    if args.size < 1 or args.repeat < 1:
        parser.error("--size and --repeat must be positive")
    commands = [path.resolve() for path in args.cli]
    if args.cases is pipeline_programs:
        commands.append(Path(sys.executable))
        print(f"Python {sys.version.split()[0]}")
    clock = child_cpu if args.cpu else time.perf_counter
    kind = "CPU" if args.cpu else "wall"
    print(f"{args.engine}, n={args.size}, median {kind} ms over {args.repeat} runs")
    for i, command in enumerate(commands, 1):
        print(f"  {i}  {command}")
    with tempfile.TemporaryDirectory(prefix="u-iter-") as directory:
        source = Path(directory) / "bench.u"
        reference = Path(directory) / "bench.py"
        for name, text, *python in args.cases(args.size):
            source.write_text(text, encoding="utf-8")
            if python:
                reference.write_text(python[0], encoding="utf-8")
            samples = [[] for _ in commands]
            for iteration in range(args.repeat + 1):
                # Rotate the first command to balance process-order effects.
                for offset in range(len(commands)):
                    index = (offset + iteration) % len(commands)
                    command = ([commands[index], "-B", reference] if index == len(args.cli)
                               else [commands[index], "run", "--engine", args.engine, source])
                    start = clock()
                    subprocess.run(command, cwd=directory, check=True)
                    elapsed = clock() - start
                    if iteration:
                        samples[index].append(elapsed * 1000)
            medians = [statistics.median(sample) for sample in samples]
            print(f"{name:18}", *(f"{ms:9.2f}" for ms in medians), flush=True)


if __name__ == "__main__":
    main()
