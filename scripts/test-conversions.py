"""Compare U scalar conversions and abs with offline CPython and U's native limits."""

import argparse
import json
import math
import os
from pathlib import Path
from random import Random
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SEED = 5521
LOW, HIGH = -(2**63), 2**63 - 1
REJECT = object()
BUILTINS = (int, float, bool, str, abs)

# Check each invalid call directly with the checker, then through an any-typed
# alias so the runtime has to enforce the same contract independently.
INVALID = (
    "int(base: 2)", "int(1, 2)", "int(false, base: 2)", 'int("1", true)',
    'int("1", base: 2.0)', 'int("1", 10, base: 2)', 'int("1", radix: 10)',
    'int("1", 7, 8)', 'int("1", "2")', "int(value: 1)", "int([])", "int(())",
    "float({})", "float(())", "float(1, 2)", "float(value: 0)",
    "bool(1, 2)", "bool(value: true)", "str(1, 2)", "str(value: 1)",
    "abs()", "abs(1, 2)", "abs(true)", 'abs("2")', "abs(value: 3)", "abs(())", "abs([1])",
)


def literal(value):
    if isinstance(value, float) and not math.isfinite(value):
        return f'float("{value}")'
    if isinstance(value, tuple):
        return repr(value)  # Only tuples of integers or unit in this corpus.
    return json.dumps(value, ensure_ascii=False, allow_nan=False)


def case(fn, *args, **kwargs):
    items = [literal(arg) for arg in args]
    items.extend(f"{key}: {literal(value)}" for key, value in kwargs.items())
    expression = f"{fn.__name__}({', '.join(items)})"
    try:
        result = fn(*args, **kwargs)
    except (ValueError, OverflowError):
        result = REJECT
    if type(result) is int and not LOW <= result <= HIGH:
        result = REJECT
    return expression, result


def radix_text(number, base):
    digits = []
    value = abs(number)
    while value or not digits:
        value, digit = divmod(value, base)
        digits.append("0123456789abcdefghijklmnopqrstuvwxyz"[digit])
    # Include mixed case, a mandatory sign, separators and non-ASCII padding.
    text = "".join(d.upper() if i % 2 else d for i, d in enumerate(reversed(digits)))
    sign = "-" if number < 0 else "+"
    return "\u2003" + sign + "_".join(text[i:i + 3] for i in range(0, len(text), 3)) + "\u00a0"


def numbers(rng):
    for fn in (int, float, bool, str):
        yield case(fn)
    for value in (True, False, 0, 1, -1, LOW, HIGH, 2**53 + 1):
        for fn in (int, float, bool):
            yield case(fn, value)
        if type(value) is int:
            yield case(abs, value)
            yield case(str, value)
    for value in (0.0, -0.0, -1.95, 1.95, math.inf, -math.inf, math.nan,
                  float(LOW), math.nextafter(float(LOW), -math.inf),
                  float(HIGH), math.nextafter(float(HIGH), 0.0)):
        for fn in (int, float, bool, abs):
            yield case(fn, value)

    for _ in range(40):
        n = rng.randint(LOW, HIGH)
        yield case(float, n)
        yield case(abs, n)
        yield case(str, n)
        # Include subnormals, numbers outside i64 and ordinary fractions.
        x = math.ldexp(rng.uniform(-1, 1), rng.randrange(-1074, 1024))
        yield case(float, repr(x))
        yield case(abs, x)
        yield case(int, x)
        yield case(int, rng.uniform(-1e9, 1e9))


def numeric_text(rng):
    for text in ("", " ", "0", "-0", "01", "+1_000", "\u2003-1_2\u00a0", "\t\n+8\r",
                 "--1", "+ 3", "1 2", "_1", "1_", "1__2", "+", "123x", "0xFF",
                 str(LOW), str(HIGH), str(LOW - 1), str(HIGH + 1)):
        yield case(int, text)
        yield case(float, text)
    for text in (".5", "-0.", "1.e-4", "1_2.3_4e+0_3", "1._2", "._5", "1_e2",
                 "1e_2", "1e+_2", "1e", "1e-", "Infinity", "-iNf", "+NaN",
                 "nan(payload)", "-1e309", "5e-324", "-1e-9999", "2.2250738585072014e-308",
                 "1.7976931348623157e308", "0x1.fp2", "1.2.3", ".", "-.0_0", "0e+0"):
        yield case(float, text)
    for base in (0, 2, 8, 10, 16, 36):
        for text in ("0", "00", "0_0", "0_1", "0012", "0x", "0X_FF", "0x__FF",
                     "-0o_77", "+0B_1001", "0o8", "0b2", "0x1z", "0b10", "-0X8000000000000000"):
            yield case(int, text, base=base)
    for text in ("+123", "  -73  ", "-0_1", "0x_", "0xf_", "+0_X2", "0" * 96, "0" * 96 + "9"):
        yield case(int, text, 0)
    for base in (LOW, -1, 1, 37, HIGH):
        yield case(int, "1", base)
    for base in range(2, 37):
        for n in (LOW, HIGH, LOW - 1, HIGH + 1, rng.randint(LOW, HIGH)):
            text = radix_text(n, base)
            yield case(int, text, base)
            yield case(int, text, base=base)


def corpus():
    rng = Random(SEED)
    yield from numbers(rng)
    yield from numeric_text(rng)
    for value in ("", "false", "0", " ", "猫", (), (0,), (0, 0), [], [False], {}, {"key": 0}):
        yield case(bool, value)
    for value in ("", "猫", "🔬\r\nλ\t", r"\d+", 2.5, (), (1,), [1, 2]):
        yield case(str, value)

    # U uses ASCII numeric digits and its own display form for str().
    for text in ("١٢", "-４２", "1٢"):
        for fn in (int, float):
            yield f"{fn.__name__}({literal(text)})", REJECT
    for value, display in ((False, "false"), (True, "true"), (-0.0, "-0"),
                           (2.0, "2"), (math.nan, "NaN")):
        yield f"str({literal(value)})", display

    aliases = [case(fn, -7) for fn in BUILTINS]
    aliases.extend(case(fn) for fn in BUILTINS if fn is not abs)
    aliases.extend([
        case(int, "ff", base=16), case(int, "  -0Xff  ", 0), case(int, "bad"),
        case(abs, LOW), case(abs, -1.25), case(int, 9.5), case(float, "2.5"),
    ])
    for expr, expected in aliases:
        yield "dyn_" + expr, expected
    for expr in INVALID:
        yield "dyn_" + expr, REJECT


def invoke(binary, cwd, source, *args, status=0):
    process = subprocess.run(
        [binary, *args, "-"], cwd=cwd, input=source.encode(), capture_output=True,
        timeout=30, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
    )
    if process.returncode != status:
        diagnostic = (process.stderr or process.stdout)[:1600].decode(errors="replace")
        raise AssertionError(f"{binary} {' '.join(args)} exited {process.returncode}\n{diagnostic}")
    return process.stdout


def verify_invalid(binary, cwd):
    source = "\n".join(INVALID) + "\n"
    errors = json.loads(invoke(binary, cwd, source, "check", "--json", status=1))
    seen = set()
    for error in errors:
        start, end = error["start"], error["end"]
        if (error["severity"] != "error" or not error["message"]
                or not 0 <= start < end <= len(source) or "\n" in source[start:end]):
            raise AssertionError(f"bad conversion diagnostic: {error!r}")
        seen.add(source.count("\n", 0, start))
    missing = [expr for i, expr in enumerate(INVALID) if i not in seen]
    if missing:
        raise AssertionError(f"{binary} checker accepted {missing!r}")


def statement(expr, expected):
    # A NUL-delimited result keeps empty strings and embedded CRLF intact.
    call = f'print("V", {expr}, sep: "", end: "\\0")'
    if expected is REJECT:
        return f'try {{ {call} }} except {{ print("E", end: "\\0") }}'
    return call


def matches(record, expected):
    if expected is REJECT:
        return record == b"E"
    if not record.startswith(b"V"):
        return False
    value = record[1:]
    if type(expected) is float:
        # Compare the exact binary64 value including the sign of zero.
        try:
            return float(value).hex() == expected.hex()
        except ValueError:
            return False
    if type(expected) is bool:
        return value == (b"true" if expected else b"false")
    return value == str(expected).encode()


def verify(binary, cwd, rows, engine):
    aliases = "".join(f"let dyn_{fn.__name__}: any = {fn.__name__}\n" for fn in BUILTINS)
    for start in range(0, len(rows), 128):
        batch = rows[start:start + 128]
        source = aliases + "\n".join(statement(*row) for row in batch) + "\n"
        output = invoke(binary, cwd, source, "run", "--engine", engine)
        records = output.split(b"\0")
        label = f"{binary} {engine} seed {SEED}"
        if records.pop() or len(records) != len(batch):
            raise AssertionError(f"{label} invalid output framing near row {start}: {output[:200]!r}")
        for (expr, expected), record in zip(batch, records, strict=True):
            if not matches(record, expected):
                wanted = "error" if expected is REJECT else repr(expected)
                raise AssertionError(f"{label} {expr}: got {record!r}, expected {wanted}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, action="append", help="CLI path (repeat for multiple builds)")
    args = parser.parse_args()
    rows = list(corpus())
    errors = sum(value is REJECT for _, value in rows)
    for path in args.ulang or [ROOT / "target/debug/ulang"]:
        binary = path.resolve(strict=True)
        with tempfile.TemporaryDirectory(prefix="u-conversions-") as cwd:
            verify_invalid(binary, cwd)
            for engine in ("auto", "interpreter"):
                verify(binary, cwd, rows, engine)
        print(f"{binary}: {len(rows) - errors} values and {errors} runtime rejections per engine "
              f"(auto, interpreter), {len(INVALID)} checker rejections, seed {SEED}")


if __name__ == "__main__":
    main()
