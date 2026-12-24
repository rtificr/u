"""Check U literal syntax, formatting and exact output against offline CPython."""

import argparse
import ast
from itertools import product
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
QUOTES = ("'", '"', "'''", '"""')
PREFIXES = ("", "r", "R", "f", "F") + tuple(
    p for raw, fmt in product("rR", "fF") for p in (raw + fmt, fmt + raw)
)


def shared():
    """Generate only the intersection of CPython and U source spellings."""
    for prefix, quote in product(PREFIXES, QUOTES):
        raw = "r" in prefix.lower()
        formatted = "f" in prefix.lower()
        mark = quote[0]
        bodies = ["", "π e\u0301 🐾 # prompt:\t", "final slash pair \\\\"]
        # A raw escaped delimiter retains its backslash. Test both parities.
        bodies.extend("quote " + "\\" * n + mark + " here" for n in (1, 3))
        bodies.append("escaped at end \\" + mark)
        if raw:
            bodies.append(r"\b\w+\s+\d+\.\S+\Z \0 \q \n")
            bodies.append(r"C:\models\run_7\\")
        else:
            bodies.append(r"""escapes \n\r\t\0! \\ \" \'""")
        if len(quote) == 3:
            bodies += [
                "one " + mark + " two " + mark * 2 + " more",
                "inside \\" + quote + " here",
                "start\n\t  # data  \n\nend🌿",
            ]
        if formatted:
            other = '"' if mark == "'" else "'"
            fill = mark if len(quote) == 3 else other
            bodies += [
                "pad: {n:" + fill + ">5}",
                "raw child: {Rf" + quote + r"\d+{n}" + quote + "}",
                "{{{n:03d}}} {label:<5} {n + 2} {n = }",
                "field: {" + quote + "same" + quote + "}",
                "nested: {f" + quote + "level {n}" + quote + "}",
                "map: { {" + mark + "k" + mark + ":n}[" + mark + "k" + mark + "] }",
                "escape: {" + mark + r"\n" + mark + "}",
            ]
            if raw:
                bodies += [r"^\w{{2,4}}\s+{n}\b$", r"\{n}\{{x}}\d"]
            if len(quote) == 3:
                bodies.append("step={n}\n{{\n  {label}\n}}\n")
                bodies.append("computed={\n  n + 2  # ignored in field\n}")
        else:
            bodies.append("unmatched { and }}} with # data")
        for body in bodies:
            yield prefix + quote + body + quote


def physical_lines():
    # U preserves physical line endings even in short strings. CPython
    # normalizes CR/CRLF in source and requires triple quotes for bare LF.
    for prefix, quote in product(PREFIXES, QUOTES):
        for ending in ("\n", "\r", "\r\n"):
            body = "🔬  " + ending + "  # data" + ending + "\tend"
            if "r" in prefix.lower():
                body = "raw\\" + ending + body
            suffix = "{n}" if "f" in prefix.lower() else ""
            yield prefix + quote + body + suffix + quote, body + ("7" if suffix else "")


def invalid():
    for prefix, quote in product(PREFIXES, QUOTES):
        begin = prefix + quote
        common = [begin + "未完", begin + "trailing\\", begin + "odd\\" + quote]
        if len(quote) == 3:
            common.append(begin + "short" + quote[:2])
        if "f" in prefix.lower():
            common += [begin + body + quote for body in ("{", "}", "{}", "{n", "{{}")]
        for literal in common:
            # Parse, never execute, malformed Python cases.
            try:
                ast.parse("value = " + literal)
            except SyntaxError:
                yield literal
            else:
                raise AssertionError(f"invalid fixture accepted by CPython: {literal!r}")
        if "r" not in prefix.lower():
            # U rejects Python-only escapes and backslash continuations.
            for escape in (r"\q", r"\x41", r"\u0041", r"\b", r"\1", "\\🌿", "\\\n"):
                yield begin + "π" + escape + "after" + quote
        if "f" in prefix.lower():
            yield begin + "{n:{n}}" + quote


def python_results():
    # One isolated interpreter parses the exact PEP 701 spelling of every
    # field. Only this module's fixed corpus goes into the generated program.
    literals = list(shared())
    program = ['import json', 'n = 7', 'label = "猫"']
    program.extend(f"print(json.dumps({expr}))" for expr in literals)
    output = subprocess.check_output(
        [sys.executable, "-I", "-B", "-X", "utf8", "-"],
        input="\n".join(program).encode(), timeout=20,
    )
    return list(zip(literals, map(json.loads, output.splitlines()), strict=True))


def invoke(binary, directory, *args, status=0):
    proc = subprocess.run(
        [binary, *args], cwd=directory, capture_output=True, timeout=30,
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
    )
    if proc.returncode != status:
        detail = (proc.stderr or proc.stdout)[:1600].decode(errors="replace")
        raise AssertionError(f"{binary} {' '.join(args)} returned {proc.returncode}\n{detail}")
    return proc.stdout


def verify_program(binary, directory, cases):
    path = directory / "main.u"
    # Deliberately noncanonical spacing makes fmt exercise each statement.
    lines = ['let n=7', 'let label="猫"']
    for i, (expr, _) in enumerate(cases):
        lines += [f"let value{i}=  {expr}", f"print( value{i} )"]
    path.write_bytes(("\n".join(lines) + "\n").encode())
    for phase in ("original", "formatted"):
        if phase == "formatted":
            invoke(binary, directory, "fmt", path.name)
            invoke(binary, directory, "fmt", "--check", path.name)
            formatted = path.read_bytes()
            offset = 0
            for i, (expr, _) in enumerate(cases):
                declaration = f"let value{i} = {expr}\n".encode()
                found = formatted.find(declaration, offset)
                if found == -1:
                    raise AssertionError(f"formatter changed literal {i}: {expr!r}")
                offset = found + len(declaration)
        invoke(binary, directory, "check", path.name)
        output = invoke(binary, directory, "run", path.name)
        # Read exact bytes, including NUL and embedded CRLF. Splitting lines
        # or enabling universal newlines would mask incorrect decoding.
        cursor = 0
        for i, (expr, expected) in enumerate(cases):
            wanted = (expected + "\n").encode()
            got = output[cursor:cursor + len(wanted)]
            if got != wanted:
                raise AssertionError(f"{phase} literal {i}: {expr!r}\ngot {got!r}, expected {wanted!r}")
            cursor += len(wanted)
        if cursor != len(output):
            raise AssertionError(f"unexpected trailing output in {phase} program")


def verify_invalid(binary, directory, bad):
    # An unclosed token can swallow the rest of its file. Isolate each
    # failure but check the directory in a single CLI process.
    folder = directory / "invalid"
    folder.mkdir()
    pending = {}
    for i, expr in enumerate(bad):
        path = folder / f"bad{i}.u"
        data = f"let n=7\nlet value={expr}".encode()
        path.write_bytes(data)
        pending[path.name] = data
    errors = invoke(binary, directory, "check", "--json", folder.name, status=1)
    seen = set()
    for error in json.loads(errors):
        name = Path(error["path"]).name
        data = pending[name]
        start, end = error["start"], error["end"]
        if error["severity"] != "error" or not error["message"] or not data.index(b"value") <= start <= end <= len(data):
            raise AssertionError(f"bad diagnostic for {data!r}: {error!r}")
        data[:start].decode()
        data[start:end].decode()
        seen.add(name)
    missing = sorted(pending.keys() - seen)
    if missing:
        samples = [pending[name].decode() for name in missing[:4]]
        raise AssertionError(f"accepted {len(missing)} malformed literals including {samples!r}")


def verify_signed_powers(binary, directory):
    minimum = "-9_223_372_036_854_775_808"
    # Keep positive 2**63 out of the shared corpus. Python has unbounded
    # integers, so only U rejects an expression needing that intermediate.
    expressions = [
        minimum, f"({minimum})**0", f"({minimum})**1",
        "-9223372036854775807**0", "-2**2", "(-2)**2",
        f"2.0**{minimum}", f"2.0**({minimum})**0", "2.0**-2**2", "2.0**(-2)**2",
    ]
    source = "".join(f"print({expr})\n" for expr in expressions)
    expected = subprocess.check_output(
        [sys.executable, "-I", "-B", "-"], input=source.encode(), timeout=20,
    ).splitlines()
    path = directory / "powers.u"
    path.write_text(source, encoding="utf-8")
    for phase in ("original", "formatted"):
        if phase == "formatted":
            invoke(binary, directory, "fmt", path.name)
            invoke(binary, directory, "fmt", "--check", path.name)
        for engine in ("auto", "interpreter", "bytecode"):
            output = invoke(binary, directory, "run", "--engine", engine, path.name).splitlines()
            for expr, want, got in zip(expressions, expected, output, strict=True):
                if json.loads(got) != json.loads(want):
                    raise AssertionError(f"{phase} {engine} {expr}: got {got!r}, expected {want!r}")
    invoke(binary, directory, "run", "-c", f"assert(({minimum}).pow(0) == 1)")
    return len(expressions)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, action="append", help="CLI path (repeat for multiple builds)")
    args = parser.parse_args()
    common = python_results()
    multiline = list(physical_lines())
    bad = list(invalid())
    bad.extend([
        "-9223372036854775808**0", "-9_223_372_036_854_775_808 ** 1.0",
        "2.0 ** -9223372036854775808 ** 0", "-9223372036854775808.pow(0)",
    ])
    for path in args.ulang or [ROOT / "target/debug/ulang"]:
        binary = path.resolve(strict=True)
        with tempfile.TemporaryDirectory(prefix="u-literals-") as folder:
            verify_program(binary, Path(folder), common + multiline)
            powers = verify_signed_powers(binary, Path(folder))
            verify_invalid(binary, Path(folder), bad)
        print(f"{binary}: {len(common)} CPython matches and {len(multiline)} exact multiline "
              f"values before and after formatting, {powers} signed power cases per engine, "
              f"{len(bad)} invalid literal uses rejected")


if __name__ == "__main__":
    main()
