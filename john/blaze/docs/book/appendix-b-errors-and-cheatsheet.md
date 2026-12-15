# Appendix B. Errors and quick reference

## Reading an error message

An error message is a map to the failed operation. Blaze diagnostics identify
the file, line, and column, then describe what was wrong. Read the location
first, find the exact source line, and compare the value's actual type with
what the operation expects.

For example, convert user text inside a `try` block so invalid numbers produce
a helpful message:

```blaze
raw = "twenty"
try {
    amount = int(raw)
    print(amount)
} catch e {
    print("Please enter a whole number; received: " + str(e))
}
```

Expected output:

```text
Please enter a whole number; received: invalid literal for int() with base 10: "twenty"
```

`int(raw)` can fail because the text is not a number. The catch-all handles the
error value and `str(e)` makes it printable. For production input, catch a
specific error kind where possible so unrelated failures remain visible.

## Common first-program mistakes

| What went wrong | Check this |
|---|---|
| An `if` body seems to include the wrong lines | Use `{ ... }`; Blaze blocks are not defined by indentation. |
| A name is missing inside a function | Declare a module binding with `global name` before assigning to it. |
| The last range number never appears | `range(start, stop)` excludes `stop`. |
| The first list element was skipped | Indexing starts at `0`. |
| A Python spelling does not parse | Blaze uses `nil`, `true`, `false`, `throw`, and `catch`. |
| A feature builds on the VM but not Native | Native AOT only supports the constructs its backend can lower; use `blaze inspect` and the compiler diagnostic. |
| A pointer operation is rejected | Low-level memory access such as `volatile_read` needs an `unsafe { ... }` block and a compatible target. |

Use the checker without running a program:

```console
blaze check --strict path/to/program.bl
blaze check --freestanding path/to/firmware.bl
```

The first applies strict type checks; the second checks freestanding constraints.
The runtime command is `blaze run file.bl`; Native AOT is
`blaze build --target native file.bl`. `blaze inspect --target vm file.bl`
shows VM instructions; its other targets include `native`, `wasm32`, and
`rp2040`.

## Quick reference

| Need | Blaze spelling |
|---|---|
| Comment | `# comment` |
| Assignment and annotation | `count = 3`, `count: i64 = 3` |
| Function | `def add(a: i64, b: i64) -> i64 { return a + b }` |
| Branch | `if ready { ... } elif waiting { ... } else { ... }` |
| Repetition | `while condition { ... }`, `for item in items { ... }` |
| List and index | `[10, 20]`, `items[0]` |
| Dictionary | `{"name": "Ada"}`, `record["name"]` |
| Boolean values | `true`, `false`; absent value `nil` |
| Logic | `and`, `or`, `not` |
| Error handling | `try { ... } catch e (ValueError) { ... } finally { ... }` |
| Raise an error | `throw "message"` |
| Module | `import csv`, `from collections import Counter` |
| Async function | `async def worker() { await aio.sleep(0) }` |
| WebAssembly export | `@wasm_export("name")` |
| Freestanding source | `# @freestanding` |
| Packed struct | `@packed` above `struct Name { ... }` |
| Type cast | `value as u8` |

## Try it yourself

Change the invalid text to `"20"` so conversion succeeds.

**Solution program:**

```blaze
raw = "20"
try {
    amount = int(raw)
    print(f"Amount: {amount}")
} catch e {
    print("Invalid amount: " + str(e))
}
```

Expected output:

```text
Amount: 20
```

When conversion succeeds, the catch body is skipped. The integer is inserted
into the output sentence by the f-string.

## A calm debugging routine

When a program stops, resist the urge to change several lines at once. Use a
small, repeatable routine:

1. Read the file, line, and column shown in the diagnostic.
2. Read the complete message; the last part often names the expected or
   received type.
3. Inspect the expression at that location and the values it uses.
4. Make one small correction.
5. Run `blaze check` before running the whole program again.
6. If the checker succeeds but the result is wrong, add a small print or a
   focused test to inspect the value.

Compiler diagnostics and runtime errors answer different questions. A
compiler diagnostic says the source could not be accepted for the requested
mode. A runtime error says the program began executing but an operation
failed—for example, converting nonnumeric text with `int()`.

## Common mistakes, with a repair

**Using a variable before assigning a value.** Give it a value before the
first use, or make sure the branch that assigns it always runs.

**Forgetting that a function must return its answer.** `print(value)` shows
the value; `return value` sends it back to the caller. They are different
jobs.

**Using `=` where a comparison is intended.** Assignment stores a value;
`==` asks whether two values are equal.

**Assuming an empty string is the same as `nil`.** `""` is text with zero
characters; `nil` means no value. Use the representation that matches the
meaning.

**Catching every error too early.** A catch-all can hide a programming bug.
Prefer a typed `catch e (ValueError)` when the operation is expected to fail
for one known reason, and let unrelated failures remain visible.

**Printing an error object without converting it.** Use `str(e)` when you
want a readable message to combine with other text.

## A small type-checking example

Suppose a function expects a whole number but receives text:

```text
def repeat(count: int) {
    ...
}

repeat("three")
```

In strict mode, the checker reports that the argument does not match the
parameter type. Convert at the boundary only after deciding what invalid
input should do:

```blaze
count = int("3")
print(count)
```

Expected output:

```text
3
```

This example deliberately converts a known valid string. For user input,
place the conversion in `try`/`catch` and show a useful message when it fails.

## More quick references

| Need | Remember |
|---|---|
| Convert text to a number | `int(text)` or `float(text)`; invalid text can fail |
| Convert a value to display text | `str(value)` |
| Count list items or string characters | `len(value)` |
| Check whether a list contains a value | `value in items` |
| Add one item to a list | `items.append(value)` |
| Remove and return an item | `items.pop()` or `items.pop(index)` |
| Loop through a dictionary | `for key in mapping { ... }` |
| Use a default on a dictionary lookup | `mapping.get(key, fallback)` |
| Build a list from a loop | `[expression for item in items]` |
| Catch one error family | `catch e (ValueError) { ... }` |
| Run a source file | `blaze run file.bl` |
| Check strict source | `blaze check --strict file.bl` |
| Build native code | `blaze build --target native file.bl` |
| Inspect generated code | `blaze inspect --target vm file.bl` |

## Try it yourself 2

Read two numeric strings, convert them, and print their sum.

**Solution program:**

```blaze
first_text = "18"
second_text = "24"
first = int(first_text)
second = int(second_text)
print(first + second)
```

Expected output:

```text
42
```

The conversions happen before addition. This avoids accidentally joining
strings or relying on implicit conversion.
