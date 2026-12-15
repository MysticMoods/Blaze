# 12. Strict mode and fixed types

## Make stronger promises about values

In ordinary VM code, Blaze can infer many types while the program runs. This
is convenient when you are learning or exploring an idea. **Strict mode**
asks for stronger promises: parameters and results should have concrete
types, and the checker can reject mismatches before the program runs.

Think of a type as a label on a container. A label helps the compiler know
what can safely fit inside and which operations make sense. A fixed-width
type also states how many bits of storage are used:

| Type | Meaning |
|---|---|
| `i8`, `i16`, `i32`, `i64` | signed integers of that width |
| `u8`, `u16`, `u32`, `u64` | unsigned integers of that width |
| `f32`, `f64` | 32-bit and 64-bit floating-point numbers |

An `i8` has a much smaller range than an `i64`. An unsigned type such as
`u8` represents nonnegative values only. Check a value before converting it
to a smaller range.

## Write a strict function

Place `# @strict` in the source file to request strict checks:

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

The parameter is a 32-bit unsigned integer. Values above 255 are replaced
with 255 before conversion to `u8`. The cast `as u8` changes the declared
representation after the range check. The `count` and `ratio` declarations
make their widths explicit.

The cast itself is not a safety check. A cast does not prove that the value
fits; the program must validate it first, as `safe_byte` does.

## Signed, unsigned, and floating-point values

Signed integers include negative values. Unsigned integers do not. Use a
signed type for quantities that can fall below zero, such as a temperature
change. Use an unsigned type for a quantity that is inherently nonnegative,
such as a buffer length, while still checking conversions at boundaries.

Floating-point types represent approximate real numbers. They are useful for
measurements, but some decimal fractions cannot be represented exactly in
binary. Do not use a float when you need exact currency arithmetic; store
whole minor units such as cents instead.

```blaze
# @strict
def circle_diameter(radius: f64) -> f64 {
    return radius * 2.0
}

radius: f64 = 3.25
print(circle_diameter(radius))
```

Expected output:

```text
6.5
```

The function accepts an `f64` and returns an `f64`. The multiplication
produces the diameter. Strict typing makes these expectations visible in the
function signature.

## What strict mode does—and does not do

Strict checking can find mismatched values before execution and help the
Native backend choose concrete representations. It does not prove that a
program's algorithm is correct, that a file exists, or that a user supplied a
reasonable value.

Run the checker without running the program:

```console
blaze check --strict path/to/program.bl
```

The directive `# @strict` also requests strict checks for that file. Keep
types close to the function boundary where they explain what a caller must
provide and what the function returns.

## Mini-program: clamp a sensor reading

Imagine a sensor reports a percentage as an unsigned 32-bit value. The
program clamps values to the valid display range 0–100:

<!-- test: native -->
```blaze
# @strict
def display_percent(reading: u32) -> u8 {
    if reading > 100 {
        return 100 as u8
    }
    return reading as u8
}

first: u32 = 72
second: u32 = 140
print(display_percent(first))
print(display_percent(second))
```

Expected output:

```text
72
100
```

The first input fits in the display range and converts directly. The second
is too large, so it is replaced by 100 before being converted to `u8`.
Clamping is a policy choice for this example; a safety-critical application
may instead report an error.

## Common mistakes

**Using a type name before learning it.** `f64` is a fixed-width float
annotation. Start with `float` in dynamic programs; use fixed-width names
when a strict or target-specific signature needs them.

**Casting before checking.** `value as u8` can lose information if `value` is
outside the range. Compare against the limit first.

**Mixing signed and unsigned assumptions.** A negative number cannot be
represented by `u8`. Choose a signed type if the domain can be negative.

**Expecting strict mode to fix logic.** A type checker can verify compatible
types, but it cannot know whether the business rule should use 100 or 255.
Write tests for the intended result.

**Comparing floats for exact decimal values.** Floating-point arithmetic can
round. For money, use integer cents and format the display separately.

## Try it yourself 1

Write a strict function that returns the larger of two `i32` numbers.

**Solution program:**

<!-- test: native -->
```blaze
# @strict
def larger(left: i32, right: i32) -> i32 {
    if left > right {
        return left
    }
    return right
}

print(larger(12, 9))
```

Expected output:

```text
12
```

Both inputs and the result are signed 32-bit integers. The function returns
the left value only when it is larger; otherwise it returns the right value.

## Try it yourself 2

Write a strict function that converts whole minutes to whole seconds.

**Solution program:**

<!-- test: native -->
```blaze
# @strict
def seconds(minutes: i64) -> i64 {
    return minutes * 60
}

print(seconds(4))
```

Expected output:

```text
240
```

The input and output types are both `i64`. Multiplication by 60 converts the
unit from minutes to seconds.
