# Formatted strings

Prefix a single-, double- or triple-quoted string with `f` to insert expressions in braces. The result is a `str`. Each field evaluates once, from left to right. A failed expression or format stops evaluation before the next field.

```u
let step = 7
let loss = 0.125
let confidence = 0.925
let label = "cat"
let line = f"step={step:04d} loss={loss:.4f} confidence={confidence:.2%} label=[{label:<8}]"
assert(line == "step=0007 loss=0.1250 confidence=92.50% label=[cat     ]")
```

Write `{{` and `}}` for literal braces. Put `=` after an expression to include its source spelling, including spaces around the equals sign. Fields without a specification use the ordinary U display of a native value.

```u
let batch = 3
assert(f"{{{batch=}}}" == "{batch=3}")
assert(f"{batch * 2 = :04d}" == "batch * 2 = 0006")
assert(f"{true} {()} {2.0}" == "true () 2")
```

## Multiline prompts and patterns

Three matching quotes let a prompt contain quotes and physical line breaks. Whitespace inside the literal becomes part of the prompt. A raw prefix keeps backslashes in the text. Interpolation still processes braces, so double the braces of a regular expression quantifier.

```u
let observation = 'a "snow fox"'
let prompt = f"""Classify the observation.
Input: {observation}
Output schema: {{"label": "..."}}"""
print(prompt)

let width = 4
let pattern = rf'^\w{{{width}}}$'
assert(pattern == r'^\w{4}$')
print(pattern)
```

```text
Classify the observation.
Input: a "snow fox"
Output schema: {"label": "..."}
^\w{4}$
```

The inserted value is data. Its quotes and braces are never parsed again as U source. When a program needs JSON, encode the values with a JSON library.

## Native specifications

The text after a field's colon follows this order. Brackets in the grammar mark optional parts.

```text
[[fill]align][sign][#][0][width][group][.precision][type]
```

| Type code | Values | Meaning |
| --- | --- | --- |
| `s` | `str` | Limit the string to at most the given precision before padding. |
| `d`, `b`, `o`, `x`, `X` | `int` | Decimal, binary, octal or hexadecimal digits. Integer presentations reject precision. |
| `f`, `F` | `float`, `int` | Fixed point with the given number of decimal places. |
| `e`, `E` | `float`, `int` | Scientific notation with the given number of decimal places. |
| `g`, `G` | `float`, `int` | Use significant digits and switch between fixed and scientific notation. Precision zero means one significant digit. |
| `%` | `float`, `int` | Multiply by 100, format as fixed point and append a percent sign. |

Floating-point codes default to precision six. They convert integers to 64-bit floating point, which can round large integers. With a nonempty specification and no type code, strings use `s` and integers use `d`. Floats keep a fractional digit in fixed notation and use significant digits when a precision is given. Other native values accept only the empty specification.

- Align left with `<`, right with `>` or center with `^`. The default is left for strings and right for numbers. A single character before the alignment sets the fill.
- Numeric `=` puts padding after the sign and base prefix. A leading zero such as `04d` gives numbers sign-aware zero padding by default.
- With `+`, show both signs. With a space, reserve one space for nonnegative numbers. The default `-` shows only negative signs.
- Use `#` for a base prefix or to retain a decimal point and trailing zeros in floating-point output.
- Group decimal digits in threes with `,` or `_`. For binary, octal and hexadecimal digits, use `_` to group in fours.

Width is a minimum. The native limits are 4096 for width and 256 for precision. String precision and width count Unicode scalar values, so combining marks count separately and terminal column widths can differ.

```u
let rate = 0.0000125
let name = "🧪模型"
assert(f"{rate:.3g}" == "1.25e-05")
assert(f"{rate:.1E}" == "1.3E-05")
assert(f"{1234567:,d} {419:#08X}" == "1,234,567 0X0001A3")
assert(f"{name:·^5.2s}" == "·🧪模··")
```

## Dynamic and Python values

The checker highlights invalid specifications on known native values. With `any`, the runtime checks the actual value. An opaque Python object receives the field's specification unchanged through Python's `__format__` protocol, including an empty string when the field has no specification. Host formats follow the host's rules and limits. A specification is literal text and cannot contain nested replacement fields.

The following example uses Python's standard library through the [Python bridge](../stdlib/python/README.md).

```u
use datetime
let day = datetime.date(2025, 1, 2)
assert(f"{day:%Y-%m-%d}" == "2025-01-02")
```
