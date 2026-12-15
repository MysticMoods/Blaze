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

## The doorway has a contract

Imagine two workshops that use different labels for the same tools. The FFI
is the doorway between them; the declaration is the label translating what
each side expects. The C compiler and linker cannot infer what your Blaze
program meant if the declaration is wrong.

The pieces in the first example have separate jobs:

| Spelling | Job |
|---|---|
| `c_import("math.h")` | Make declarations from the C header available |
| `link("m")` | Ask the native linker to include the math library |
| `extern def ...` | Describe the C function's name, parameters, and result |
| `def vector_length(...)` | Provide an ordinary Blaze wrapper around the foreign call |

The parameter types and return type must match the C function's ABI: how
values are passed across the machine-code boundary. A mismatch can produce
incorrect results or crash the process, rather than a normal Blaze error.
Only use declarations from a header you have checked.

The Native AOT FFI supports a narrow set of scalar argument and return types.
It is not a general way to pass Blaze lists or dictionaries into C. Start
with numbers, use the header's exact signature, and keep the foreign call
inside a small wrapper.

## Addresses, pointers, and unsafe blocks

A pointer is a number used as an address to a location in memory. An address
may point to hardware, a C-owned buffer, or memory that has already gone
away. Unlike an ordinary list index, a raw address does not automatically
prove that a value exists there or that it has the right layout.

`*const T` describes a pointer to a value that should not be written through
that pointer; `*mut T` describes a pointer that can be written. These types
do not make an invalid address safe. The `unsafe { ... }` block marks the
place where the programmer takes responsibility for the validity and
correctness of the operation.

This tiny outline is intentionally not an executable FFI example: the
addresses and pointer operations are meaningful only for a particular
target and memory map.

```text
check the target's memory map
convert the documented address to the required pointer type
perform the volatile read/write inside unsafe { ... }
validate the result before using it
```

For real syntax and a buildable firmware example, Chapter 18 uses
`volatile_read` and `volatile_write` with the RP2040 register map. Do not copy
its addresses into a desktop program. The hardware-specific boundary belongs
in a small function so the rest of the application can work with ordinary
typed values.

## Mini-program: measure a vector

The `hypot` example is a small, realistic wrapper: it asks the C math library
to calculate the length of a two-dimensional vector, then exposes that result
as a Blaze function. A vector of 3 units east and 4 units north has length 5.

Build the source with:

```console
blaze build --target native vector.bl
```

The build needs a C compiler and a linker. It cannot run on the VM because
the VM does not implement these `extern` calls.

The number `5.0` is the expected output. The wrapper could later validate
inputs or convert units without exposing the foreign declaration to every
caller. This is one of the most useful FFI patterns: isolate target-specific
details behind an ordinary Blaze function.

## Common mistakes

**Leaving out the library link.** A header tells the compiler about a
function; it does not always include the compiled library implementation.
`link("m")` supplies the math library for `hypot`.

**Declaring the wrong parameter width.** C `double` and Blaze `f64` match in
this example. Check the header instead of guessing; a wrong ABI declaration
can corrupt the call.

**Expecting `extern def` to work in the VM.** These declarations are for
Native AOT. Use a supported VM module when the program needs to run under the
interpreter.

**Assuming an address is valid because it fits in a pointer.** A pointer can
still point to unmapped or unrelated memory. Confirm the target and lifetime
before dereferencing.

**Making the unsafe area too large.** Keep unsafe operations in one small
wrapper, then return to safe, typed values as soon as possible.

**Treating hardware registers like ordinary variables.** Hardware can change
registers without your program. Use volatile operations where the target
requires them; ordinary cached reads are not a substitute.

## Try it yourself 1

Use the C math library's `sqrt` function to find the square root of 81.

**Solution program:**

<!-- test: native -->
```blaze
link("m")
c_import("math.h")
extern def sqrt(value: f64) -> f64

print(sqrt(81.0))
```

Expected output:

```text
9.0
```

The declaration matches C's `double sqrt(double)` signature. `link("m")`
provides the math library, and the Native executable calls it.

## Try it yourself 2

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
