# 16. C FFI and unsafe code

## Calling a tool written in another language

A foreign-function interface (FFI) is a doorway between Blaze and a library
written in C. `c_import()` names a C header, `link()` names a library for the
Native linker, and `extern def` describes the function's name and typed inputs
and output. The declaration is a promise: the C function really must have a
compatible signature.

<!-- test: native -->
```blaze
link("m")
c_import("math.h")

extern def hypot(x: f64, y: f64) -> f64

def vector_length(x: f64, y: f64) -> f64 {
    return hypot(x, y)
}

print(vector_length(3.0, 4.0))
```

Expected output:

```text
5.0
```

`math.h` declares `hypot`; the `extern def` gives Blaze the two-number
interface. `link("m")` asks the system linker for the math library. The wrapper
keeps the C call behind a Blaze function. This example must be built for Native
AOT; the VM does not load these C declarations as callable functions.

Pointers are addresses, much like a street address points to a house. A raw
pointer can refer to invalid memory, so a mistaken operation can corrupt a
process. In Blaze, `unsafe { ... }` marks low-level operations that the type
checker cannot prove safe. For instance, RP2040 memory-mapped hardware reads
and writes require an unsafe block; see the next chapter for a complete example.
Use safe functions around unsafe operations and keep the unsafe section small.

## Try it yourself

Call the C `abs` function through the same FFI doorway.

**Solution program:**

<!-- test: native -->
```blaze
c_import("stdlib.h")
extern def abs(value: i32) -> i32

print(abs(-42))
```

Expected output:

```text
42
```

The C header declares `abs`, and the Native AOT compiler links the normal C
runtime. The result is a signed 32-bit integer.
