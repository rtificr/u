"""Compare bounded U command-line workflows with CPython's standard library."""

import argparse
from functools import partial
from itertools import batched, islice, starmap
import json
import os
from pathlib import Path
from random import Random
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SEED = 7823


# A rolling score with nested loop exits. Operands of / and % stay nonnegative
# so Python floor division agrees with U integer division.
SCALAR = """
fn sample(seed: int, size: int, stride: int) {
    let score = seed
    for i in range(size, -1, -stride) {
        if i % 5 == 0 { continue }
        let delta = i + seed
        delta **= 2
        delta /= 3
        for j in range(1, size + 1, stride) {
            if j > i { break }
            if j % 3 == 0 { continue }
            delta += j
            delta *= 3
            delta %= 1009
            if delta % 11 == 0 { break }
        }
        score *= 31
        score += delta + size
        score -= i
        score %= 65521
        if score % 17 == 0 { break }
    }
    print(score)
}
"""


def scalar(seed, size, stride):
    score = seed
    for i in range(size, -1, -stride):
        if i % 5:
            delta = (i + seed) ** 2 // 3
            for j in range(1, i + 1, stride):
                if j % 3:
                    delta = (delta + j) * 3 % 1009
                    if delta % 11 == 0:
                        break
            score = (31 * score + delta + size - i) % 65521
            if score % 17 == 0:
                break
    return score


# Extract short labeled substrings, then inspect exactly which inputs remain
# after an early exit, a skipped record, or the shorter zip stream running out.
FEATURES = """
use json

fn sample(xs: [int], text: str, start: int, stop: int, step: int, offset: int) {
    let original = (xs[offset], text[offset])
    xs[offset] += step
    let crop = (xs[start:stop:step], text[start:stop:step], text[:offset:-1], xs[offset::-2])
    let grams = [
        (text[i:i + n], x) for (i, x) in enumerate(xs) if x > 0
        for n in range(1, 4) if i + n <= len(text)
    ]

    let left = iter(xs)
    let right = iter(range(start, stop, step))
    let prefix: [(int, int)] = []
    for (rank, (x, y)) in enumerate(zip(left, right), start: offset) {
        if x < 0 { continue }
        prefix.push((rank, x + y))
        if len(prefix) == 2 { break }
    }
    let rest = ([x for x in left], [y for y in right])
    let chars = iter(text)
    let pairs = [a + b for (a, b) in zip(chars, chars)]
    print(json.dumps((original, crop, grams, prefix, rest, pairs)))
}
"""


def features(values, text, start, stop, step, offset):
    xs = values.copy()
    original = xs[offset], text[offset]
    xs[offset] += step
    crop = xs[start:stop:step], text[start:stop:step], text[:offset:-1], xs[offset::-2]
    grams = [(text[i:i + n], x) for i, x in enumerate(xs) if x > 0
             for n in range(1, min(len(text) - i, 3) + 1)]
    left, right = iter(xs), iter(range(start, stop, step))
    valid = ((rank, x + y) for rank, (x, y) in enumerate(zip(left, right), offset) if x >= 0)
    prefix = list(islice(valid, 2))
    pairs = [text[i:i + 2] for i in range(0, len(text) - 1, 2)]
    return original, crop, grams, prefix, (list(left), list(right)), pairs


# starmap calls a U closure through partial. A trace distinguishes correct
# lazy pulls from eager evaluation that happens to produce the same result.
CALLBACKS = """
use builtins
use functools
use itertools
use json
use contextlib.nullcontext

fn sample(xs: [int], offset: int, scale: int, limit: int) {
    let calls: [int] = []
    fn score(index: int, x: int, bias: int = 1) -> int {
        calls.push(index)
        x * scale + index + bias
    }
    let source = enumerate(xs, start: offset)
    let options = {"bias": xs[-1]}
    let mapped = itertools.starmap(functools.partial(score, ...:options), source)
    let window = [x for x in iter(itertools.islice(mapped, limit))]
    let ranked = builtins.sorted(window, key: |x: int| x * x, reverse: true)
    let rest = [(i, x) for (i, x) in source]
    with nullcontext((offset, xs[0])) as (i, x) {
        let direct = (score(i, x), score(...[i, x], ...:options))
        print(json.dumps((ranked, rest, direct, calls)))
    }
}
"""


def callbacks(xs, offset, scale, limit):
    calls = []

    def score(index, x, bias=1):
        calls.append(index)
        return x * scale + index + bias

    source = enumerate(xs, offset)
    mapped = starmap(partial(score, bias=xs[-1]), source)
    ranked = sorted(islice(mapped, limit), key=abs, reverse=True)
    direct = score(offset, xs[0]), score(offset, xs[0], bias=xs[-1])
    return ranked, list(source), direct, calls


# Interleave a generator with Python islice, then exhaust the same cursor in
# U. Each nested pair is pulled at most once. Equal dictionary keys overwrite
# their values while retaining their first insertion position.
STREAMS = """
use json
use itertools

fn sample(xs: [int], offset: int, scale: int, limit: int) {
    let visited: [int] = []
    fn record(i:int, v:int) -> int { visited.append(i); v }
    let batches = (
        (i, record(i, scale * x + y)) for i, x in enumerate(xs, offset)
        if x > 0 for y in range(x) if (x + y) % 2 == 0
    )
    let head = [pair for pair in itertools.islice(batches, limit)]
    let at_head = visited
    let tail = collect(batches)
    let lookup = {x: i for i, x in enumerate(xs, offset)}
    let s = sum(v for _, v in tail)
    let found = any_of(i > offset for i, _ in tail)
    let complete = all_of(i >= offset for i, _ in tail)
    print(json.dumps((head, at_head, tail, visited, lookup.items(), s, found, complete)))
}
"""


def streams(xs, offset, scale, limit):
    visited = []

    def record(i, value):
        visited.append(i)
        return value

    batches = ((i, record(i, scale * x + y)) for i, x in enumerate(xs, offset)
               if x > 0 for y in range(x) if (x + y) % 2 == 0)
    head = list(islice(batches, limit))
    at_head = visited.copy()
    tail = list(batches)
    lookup = {x: i for i, x in enumerate(xs, offset)}
    return (head, at_head, tail, visited, list(lookup.items()), sum(v for _, v in tail),
            any(i > offset for i, _ in tail), all(i >= offset for i, _ in tail))


# Match CPython on overlapping assignments, stride length, membership and
# exact cursor position. U additionally returns the assigned subsequence.
SLICES = """
use json
use python
use builtins

fn sample(xs: [int], text: str, start: int, stop: int, step: int, offset: int) {
    let lookup = {v:i for i,v in enumerate(xs)}
    let stream = iter(xs)
    let seen = offset in stream
    let members = (
        seen, collect(stream), text[offset] in text, offset not in lookup,
        offset in builtins.set(xs), text not in python.keep([text]),
        "🍎" in text, offset in (start, stop, step)
    )
    let n = len(xs[start:stop:step])
    let update = (xs[start:stop:step] = (i - 100 for i in range(n)))
    let first = xs
    xs[start:stop] = [offset, 1_024]
    let second = xs
    xs[1:-1] = xs[1:-1:2]
    xs[::-1] = xs
    let size = len(xs)
    print(json.dumps((members, update, first, second, xs, f"{size:03d}")))
}
"""


def slices(xs, text, start, stop, step, offset):
    xs = xs[:]
    source = iter(xs)
    lookup = {v: i for i, v in enumerate(xs)}
    members = (offset in source, list(source), text[offset] in text, offset not in lookup,
               offset in set(xs), text not in [text], "🍎" in text, offset in (start, stop, step))
    update = [i - 100 for i in range(len(xs[start:stop:step]))]
    xs[start:stop:step] = iter(update)
    first = xs[:]
    xs[start:stop] = [offset, 1_024]
    second = xs[:]
    xs[1:-1] = xs[1:-1:2]
    xs[::-1] = xs
    return members, update, first, second, xs, f"{len(xs):03d}"


CHAINS = """
use json
fn sample(xs: [int], offset: int, scale: int, limit: int) {
    let history: [int] = []
    fn note(x: int) -> int { history.push(x); x }
    let valid = note(offset) <= note(scale) < note(limit) != note(xs[-1]) in xs
    let seen = note(limit) == note(xs[0]) not in [scale, offset]
    let small = [x for x in xs if offset < x <= limit]
    let stream = iter(xs)
    let present = 0 <= scale < limit in stream
    let first, ...rest = xs
    let ...lead, last = xs
    let bits = (scale & limit, scale | offset, scale ^ limit, ~offset, scale << 3, offset >> 1)
    print(json.dumps((history,valid,seen,small,present,collect(stream),first,rest,lead,last,bits)))
}
"""


def chains(xs, offset, scale, limit):
    history = []

    def note(x):
        history.append(x)
        return x

    valid = note(offset) <= note(scale) < note(limit) != note(xs[-1]) in xs
    seen = note(limit) == note(xs[0]) not in [scale, offset]
    small = [x for x in xs if offset < x <= limit]
    stream = iter(xs)
    present = 0 <= scale < limit in stream
    first, *rest = xs
    *lead, last = xs
    bits = (scale & limit, scale | offset, scale ^ limit, ~offset, scale << 3, offset >> 1)
    return history, valid, seen, small, present, list(stream), first, rest, lead, last, bits


TEXT = """
use json

fn sample(s:str, sep:str, count:int) {
    let words = s.split()
    let clipped = s.split(maxsplit:count)
    let fields = s.split(sep, count)
    let rebuilt = sep.join(field for field in fields)
    let tokens = "|".join(word for word in words if word != "x")
    print(json.dumps((words,clipped,fields,rebuilt,tokens,".".join(s))))
}
"""


def split_text(s, sep, count):
    words = s.split()
    clipped = s.split(maxsplit=count)
    fields = s.split(sep, count)
    rebuilt = sep.join(field for field in fields)
    tokens = "|".join(word for word in words if word != "x")
    return words, clipped, fields, rebuilt, tokens, ".".join(s)


# Run the same recurrence by packing a pair and by updating separate cells.
# Observers must see both old values during each RHS, once and in source order.
RECURRENCE = """
use json

fn sample(a: int, b: int, steps: int) {
    let left, right = a, b
    let pair = a, b
    let trace: [(int, int, int)] = []
    fn observe(slot: int, value: int) -> int {
        trace.append((slot, left, right))
        value
    }
    fn advance() -> (int, int) {
        return observe(0, right), observe(1, left + right)
    }
    for i in range(steps) {
        pair = pair[1], pair[0] + pair[1]
        if i % 2 == 0 {
            left, right = observe(0, right), observe(1, left + right)
        } else {
            (left, right) = advance()
        }
    }
    let state = left, right
    left, right = right, left
    let swapped = left, right
    (left, right) = pair
    print(json.dumps((state, swapped, (left, right), trace)))
}
"""


def recurrence(left, right, steps):
    trace = []
    for _ in range(steps):
        trace.extend([(0, left, right), (1, left, right)])
        left, right = right, left + right
    state = left, right
    return state, (right, left), state, trace


# Copy repeated array inputs and old snapshots explicitly on the Python side
# to model U value semantics. The tag comes from the old label endpoints.
RECORDS = """
use json

fn sample(values: [int], text: str, shift: int) {
    let left, right = [shift], [shift]
    left, right = values, values
    left[0] += shift
    right.append(values[0])
    let snapshot = left, right
    let first, ...middle, last = values
    let lead, ...chars, trail = text
    let tag = text
    (first, ...middle, last), (lead, ...chars, trail), (_, tag, _) =
        left[::-1], text[::-1], (first, lead + trail, last)
    left, right = right, left
    left[0] -= shift
    right.append(last)
    print(json.dumps((values, snapshot, left, right, first, middle, last, lead, chars, trail, tag)))
}
"""


def records(values, text, shift):
    left, right = values.copy(), values.copy()
    left[0] += shift
    right.append(values[0])
    snapshot = left.copy(), right.copy()
    first, *middle, last = reversed(left)
    lead, *chars, trail = reversed(text)
    tag = text[0] + text[-1]
    left, right = right, left
    left[0] -= shift
    right.append(last)
    return values, snapshot, left, right, first, middle, last, lead, chars, trail, tag


# Pull lazily from cursors that close over the target cells. Discarding a
# rest must still consume its elements, including all their side effects.
DRAINS = """
use json

fn sample(xs: [int], bias: int, scale: int) {
    let low, high = bias, scale
    let middle: [int] = []
    let visits: [(int, int, int)] = []
    fn transform(i: int, x: int) -> int {
        visits.append((i, low, high))
        (x + low) * high
    }
    let source = (transform(i, x) for i, x in enumerate(xs))
    low, ...middle, high = source
    let window = low, middle, high
    let prefix, suffix = middle, middle
    (...prefix, low), (high, ...suffix) = xs, xs
    let reverse = (transform(i, x) for i, x in enumerate(xs[::-1]))
    (low, ..._, high) = reverse
    print(json.dumps((window, prefix, suffix, low, high, visits, collect(source), collect(reverse))))
}
"""


def drains(xs, bias, scale):
    visits = []
    low, high = bias, scale

    def transform(i, value):
        visits.append((i, low, high))
        return (value + low) * high

    source = (transform(i, x) for i, x in enumerate(xs))
    low, *middle, high = source
    window = low, middle, high
    (*prefix, low), (high, *suffix) = xs, xs
    reverse = (transform(i, x) for i, x in enumerate(reversed(xs)))
    low, *_, high = reverse
    return window, prefix, suffix, low, high, visits, list(source), list(reverse)


# U stages nested unpacking and conversions before writing any target.
# A failed batch keeps mutations performed by the RHS itself. Stage the
# corresponding Python operation in locals to enforce that same boundary.
BATCHES = """
use json

fn sample(initial: int, epoch: int, mode: int) {
    let left: int = initial
    let right: int = epoch
    let weight: float = 0.25
    let visits: [int] = []
    fn batch() -> any {
        left += 1
        visits.append(left)
        if mode == 0 { return right, (left, epoch + 2) }
        if mode == 1 { return right, (left, "bad") }
        if mode == 2 { return right, [left] }
        if mode == 3 { return right, [left, epoch, 0] }
        if mode == 4 { return right, ("bad", epoch) }
        raise "invalid batch"
    }
    let accepted = try {
        left, (weight, right) = batch()
        true
    } except {
        false
    }
    print(json.dumps((accepted, left, weight, right, visits)))
}
"""


def batches(initial, epoch, mode):
    left, weight, right = initial, 0.25, epoch
    visits = []

    def batch():
        nonlocal left
        left += 1
        visits.append(left)
        if mode == 5:
            raise ValueError("invalid batch")
        rows = [(left, epoch + 2), (left, "bad"), [left], [left, epoch, 0], ("bad", epoch)]
        return right, rows[mode]

    try:
        next_left, (metric, next_right) = batch()
        if type(next_right) is not int:
            raise TypeError("invalid epoch")
        left, weight, right = next_left, float(metric), next_right
        accepted = True
    except (ValueError, TypeError):
        accepted = False
    return accepted, left, weight, right, visits


# Operands with visible effects force each engine to evaluate in source
# order and bind in declaration order, including nested inlined calls.
NAMED = """
fn digits(x: int, y: int, z: int) -> int: 100*x + 10*y + z
fn mix(x: int, /, factor: int, *, offset: int) -> int: x * factor + offset
fn sample(seed: int, size: int, stride: int) {
    let current = seed
    let score = 0
    for i in range(size) {
        let code = digits(z:current++, x:current++, y:current++)
        let offset = mix(code, offset:i, factor:stride)
        score = mix(score, offset:offset, factor:7) % 65521
    }
    print(score)
}
"""


def named(seed, size, stride):
    def digits(x, y, z):
        return 100*x + 10*y + z

    def mix(x, /, factor, *, offset):
        return x * factor + offset

    values = iter(range(seed, seed + size * 3))
    score = 0
    for i in range(size):
        code = digits(z=next(values), x=next(values), y=next(values))
        score = mix(score, offset=mix(code, offset=i, factor=stride), factor=7) % 65521
    return score


GROUPS = """
use json
fn sample(xs: [int], n: int, mode: int) {
    let cursor = iter(xs)
    let chunks = batched(cursor, n, strict: mode == 1)
    let groups: [[int]] = []
    let failed = false
    try {
        for chunk in chunks {
            groups.append(chunk)
            if len(groups) == 2 { break }
        }
    } except {
        failed = true
    }
    print(json.dumps((groups, failed, collect(cursor))))
}
"""


def groups(xs, n, mode):
    cursor = iter(xs)
    rows = []
    failed = False
    try:
        for row in batched(cursor, n, strict=(mode == 1)):
            rows.append(row)
            if len(rows) == 2:
                break
    except ValueError:
        failed = True
    return rows, failed, list(cursor)


# Pull part of a stream, change a live field and replace the receiver.
# The saved method still belongs to the original receiver.
LAYERS = """
use json

class Affine {
    let weight: int = 1
    let bias: int = 0
    fn apply(x: int, /, gain: int = 1, *, offset: int = 2) -> int {
        x * self.weight * gain + self.bias + offset
    }
    fn keep(x: int) -> bool: x > self.bias
}

fn sample(xs: [int], bias: int, scale: int, limit: int) {
    let model = Affine()
    model.weight = scale
    model.bias = bias
    let head = model.apply
    let rows = (
        (model.apply(x), head(x, offset: 3, gain: 2)) for x in xs if model.keep(x)
    )
    let prefix: [(int, int)] = []
    for i in range(limit) {
        let next = rows.next()
        if next.isNone() { break }
        prefix.append(optionOr(next, (0, 0)))
    }
    model.weight += 1
    model = Affine()
    model.bias = -bias
    let total = 0
    for x in xs { total += model.apply(x, offset: bias) }
    print(json.dumps((prefix, collect(rows), total)))
}
"""


def layers(xs, bias, scale, limit):
    class Affine:
        def __init__(self, weight=1, bias=0):
            self.weight = weight
            self.bias = bias

        def apply(self, x, /, gain=1, *, offset=2):
            return x * self.weight * gain + self.bias + offset

    model = Affine(scale, bias)
    head = model.apply
    rows = ((model.apply(x), head(x, offset=3, gain=2)) for x in xs if x > model.bias)
    prefix = list(islice(rows, limit))
    model.weight += 1
    model = Affine(bias=-bias)
    total = sum(model.apply(x, offset=bias) for x in xs)
    return prefix, list(rows), total


# A producer may suspend midway through a delegated batch. Compare both
# the rows it yields and the residual progress visible through aliases.
PRODUCERS = """
use json

fn sample(xs: [int], offset: int, scale: int, limit: int) {
    let seen = 0
    fn* preprocess(input: Iterator<int>) -> Iterator<int> {
        let carry = offset
        for x in input {
            seen++
            if x < offset { continue }
            carry += scale * x
            yield carry
        }
    }
    fn* expand(x: int) -> Iterator<int> {
        let i = 0
        while i < 3 {
            yield x + i
            if i == 1 && x < 0 { break }
            i++
        }
    }
    fn* output(input: Iterator<int>) -> Iterator<int> {
        for x in preprocess(input) {
            if x > 40 { return }
            yield from expand(x)
        }
    }
    let source = iter(xs)
    let stream = output(source)
    let prefix: [int] = []
    for i in range(limit) {
        let value = stream.next()
        if value.isNone() { break }
        prefix.append(optionOr(value, 0))
    }
    let before = seen
    let stolen = optionOr(source.next(), 99)
    let rest = collect(stream)
    print(json.dumps((prefix, before, stolen, rest, seen, collect(source))))
}
"""


def producers(xs, offset, scale, limit):
    seen = 0

    def preprocess(source):
        nonlocal seen
        carry = offset
        for x in source:
            seen += 1
            if x >= offset:
                carry += scale * x
                yield carry

    def output(source):
        for x in preprocess(source):
            if x > 40:
                return
            yield from range(x, x + (2 if x < 0 else 3))

    source = iter(xs)
    stream = output(source)
    prefix = list(islice(stream, limit))
    before = seen
    stolen = next(source, 99)
    return prefix, before, stolen, list(stream), seen, list(source)


def corpus():
    rng = Random(SEED)
    loops, rows, windows = [], [], []
    for i in range(48):
        loops.append((rng.randrange(100), i, 1 + i % 5))
        size = 1 + i % 16
        xs = [rng.randrange(-8, 9) for _ in range(size)]
        text = "".join(rng.choices("abλ猫🍎e\u0301", k=size))
        offset = -rng.randint(1, size)
        start, stop = rng.sample(range(-20, 21), 2)
        rows.append((xs, text, start, stop, rng.choice([-3, -1, 1, 2]), offset))
        windows.append((xs, offset, rng.randint(-3, 3), rng.randrange(size + 3)))
    # Keep these ranges tiny even though their endpoint distance spans i64.
    low, high = -(2**63), 2**63 - 1
    rows.extend([
        ([0, 0, 0], "aλ猫", low, high, high, -3),
        ([0, 0, 0], "aλ猫", high, low, low, -3),
        ([1], "🍎", high, high, -1, -1),
        ([1, -1, 1, 0], "🍎e\u0301A", -2, -11, -1, -4),
    ])
    yield "scalar", SCALAR, scalar, loops, ("auto", "bytecode", "interpreter")
    yield "named", NAMED, named, loops, ("auto", "bytecode", "interpreter")
    chunks = [(list(range(n)), width, strict)
              for n in (0, 1, 2, 3, 4, 5, 7, 23)
              for width in (1, 2, 4) for strict in (0, 1)]
    yield "producers", PRODUCERS, producers, windows, ("auto", "interpreter")
    yield "layers", LAYERS, layers, windows, ("auto", "interpreter")
    yield "groups", GROUPS, groups, chunks, ("auto", "interpreter")
    yield "slices", SLICES, slices, rows, ("auto", "interpreter")
    yield "features", FEATURES, features, rows, ("auto",)
    yield "callbacks", CALLBACKS, callbacks, windows, ("auto",)
    yield "streams", STREAMS, streams, windows, ("auto",)
    yield "chains", CHAINS, chains, windows, ("auto", "interpreter")
    texts = []
    for i in range(72):
        sep = rng.choice(["a", "b", "🍎", " ", "x", "::", "\t", "λ"])
        s = "".join(rng.choices(["a", sep, sep * 2, "x", " ", "\t", "🍎", "\u2003",
                                 "xλ", "猫", "\n", "e\u0301", "\u00a0"], k=i % 19))
        texts.append((s, sep, rng.choice([-10, -1, 0, 1, 2, 7, 2**63 - 1])))
    yield "text", TEXT, split_text, texts, ("auto", "interpreter")

    # Keep endpoints and empty rests in the matrix independently of the seed.
    states = [(0, 1, 0), (0, 1, 1), (0, 1, 90), (-1, 1, 19), (0, 0, 12), (7, -9, 2)]
    states.extend((rng.randint(-100, 100), rng.randint(-100, 100), rng.randrange(30))
                  for _ in range(48 - len(states)))
    label_rows, drain_rows = [], []
    for i in range(48):
        values = [rng.randint(-100, 100) for _ in range(2 + i % 12)]
        text = "".join(rng.choices("λ🍎猫a e\u0301\n", k=2 + i % 13))
        shift = rng.randint(-8, 8)
        label_rows.append((values, text, shift))
        drain_rows.append((values, shift, i % 7 - 3))
    pairs = [(0, 1), (1, 0), (0, 0), (-7, 4), (7, -4), (-9, -9), (80, 80), (2**53, -11)]
    modes = [(x, y, mode) for x, y in pairs for mode in range(6)]
    engines = ("auto", "interpreter")
    yield "recurrence", RECURRENCE, recurrence, states, engines
    yield "records", RECORDS, records, label_rows, engines
    yield "drains", DRAINS, drains, drain_rows, engines
    yield "batches", BATCHES, batches, modes, engines


def verify(binary, folder, name, program, reference, cases, engines):
    # This corpus only contains integers, simple Unicode strings and arrays,
    # all of which have identical literal spellings in U and unescaped JSON.
    calls = [f"sample({json.dumps(case, ensure_ascii=False)[1:-1]})" for case in cases]
    source = folder / f"{name}.u"
    source.write_text(program + "\n".join(calls) + "\n", encoding="utf-8")
    expected = [json.dumps(reference(*case)) for case in cases]
    for engine in engines:
        output = subprocess.check_output(
            [binary, "run", "--engine", engine, source], cwd=ROOT, text=True,
            timeout=30, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
        ).splitlines()
        label = f"{binary} {name}/{engine} seed {SEED}"
        if len(output) != len(expected):
            raise AssertionError(f"{label}: got {len(output)} lines, expected {len(expected)}")
        for call, actual, wanted in zip(calls, output, expected, strict=True):
            if actual != wanted:
                raise AssertionError(f"{label} {call}\nU: {actual}\nPython: {wanted}")
    return len(cases) * len(engines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, action="append", help="CLI path (repeat for multiple builds)")
    for path in parser.parse_args().ulang or [ROOT / "target/debug/ulang"]:
        binary = path.resolve(strict=True)
        with tempfile.TemporaryDirectory() as folder:
            count = sum(verify(binary, Path(folder), *suite) for suite in corpus())
        print(f"{binary}: {count} workflow results matched CPython (seed {SEED})")


if __name__ == "__main__":
    main()
