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
