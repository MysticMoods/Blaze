# 12. Strict mode and fixed types

## Labels that fit a fixed-size container

In ordinary VM code, Blaze can infer a value's type as the program runs. Strict
mode asks for more explicit promises: annotate parameters and results so the
checker can reject mismatches before execution and the native compiler can
choose concrete representations.

Fixed-width integer types include signed `i8`, `i16`, `i32`, `i64` and unsigned
`u8`, `u16`, `u32`, `u64`. `f32` and `f64` are fixed-width floating-point
types. A cast uses `as`, for example `value as u8`. A narrower type has a
smaller range, so check the value before narrowing it.

<!-- test: native -->
```blaze
# @strict
def safe_byte(value: u32) -> u8 {
    if value > 255 {
        return 255 as u8
    }
    return value as u8
}

count: i64 = 6
ratio: f64 = 1.5
print(safe_byte(260), count, ratio)
```

Expected output:

```text
255 6 1.5
```

`safe_byte` clamps values above the largest 8-bit unsigned value before
converting. The `count` and `ratio` declarations make their widths explicit.
The Native AOT verifier builds and executes this whole program.

Run `blaze check --strict file.bl` when you want a strict diagnostic pass
without running the program. The `# @strict` directive also applies strict
checking to a source file and enables eligible Native scalar lowering. Types
are useful promises, not a way to make an out-of-range value safe by itself.

## Try it yourself

Write a strict function that returns the larger of two `i32` numbers.

**Solution program:**

```blaze
# @strict
def larger(a: i32, b: i32) -> i32 {
    if a > b {
        return a
    }
    return b
}

print(larger(12, 9))
```

Expected output:

```text
12
```

The function compares the inputs and returns one with the same declared type.
