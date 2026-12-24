# Numeric C bindings

The CLI exposes a small set of system math functions with fixed C prototypes. These can be used without any native loading option. A U name can differ from the name in the library.

```u
extern c "m" {
    fn cosine(value: float) -> float as "cos"
    fn power(x: float, y: float) -> float as "pow"
}
assert(cosine(0.0) == 1.0)
assert(power(2.0, 3.0) == 8.0)
```

The reviewed unary symbols are `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `exp`, `log`, `log10`, `sqrt`, `fabs`, `ceil` and `floor`. The two-argument symbols are `atan2`, `pow` and `fmod`. Every parameter and result in this table is a `float`. The literal library name is `"m"`. A mismatched declaration is refused, including in raw mode.

## ABI and call rules

| U type | C type | Argument value |
| --- | --- | --- |
| `int` | `int64_t` | Signed 64-bit integer |
| `float` | `double` | 64-bit floating-point number |

A native function takes zero to four positional arguments. Each argument and the result can independently be `int` or `float`. The loader selects a function pointer with those exact types in declaration order. Parameter names are retained for diagnostics.

For a C function declared as `double adjust(int64_t n, double score)`, write `fn adjust(n: int, score: float) -> float` inside the matching `extern c` block. Call it with `adjust(3, 1.0)`. Both `adjust(3.0, 1.0)` and `adjust(3, 1)` fail because U's ordinary numeric widening does not apply to this ABI. Values arriving through `any` or an argument spread also have to match each slot. Duplicate parameter names, named arguments, strings, pointers and variadic calls are rejected.

`ulang check` validates the declaration and call shape without opening a library. It cannot establish that a library exports a symbol, that its ABI matches the declaration, or that a numeric function is safe to invoke.

## Dynamic loading

Only use `ulang run --allow-unsafe-ffi file.u` or `ulang test --allow-unsafe-ffi` for trusted code with independently verified libraries and exact prototypes. The option applies to every native declaration in the selected program and its imports. Libraries may run initialization or finalization code. A wrong prototype, unsupported argument domain, process exit or native error can corrupt memory or terminate the process. A binary name, extension or symbol is insufficient evidence of the ABI. Prefer an absolute library path for a local binding.

The safe Rust entry point `u_ffi::load_function` resolves the reviewed table. The unsafe `u_ffi::load_unchecked` API carries the raw library, lifetime and call-safety requirements in its Rust documentation. The handle stays alive alongside each function pointer. A missing library never falls back to an unrelated system library.

The [fixture suite](../crates/u-ffi/tests/ffi.rs) builds a local C library on Unix, exercises all 62 numeric prototypes, checks wrong types in every parameter position and checks missing-library and missing-symbol failures. Run it with `cargo test -p u-ffi --locked`.
