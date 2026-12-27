# Blaze Language Cheatsheet (v1.5.0 LLM Reference)

Blaze uses `{ ... }` blocks (never Python indentation), `#` comments, dynamic VM execution (`blaze run`), Native AOT compilation via C11/C23 (`blaze build --target native`), WASM32 (`--target wasm32`), and bare-metal RP2040 (`--target rp2040`).

---

## 1. Compiler Directives & Checks

| Directive | Meaning |
|---|---|
| *(none)* | Hosted VM/Native dynamic `Value` mode; advisory type warnings |
| `# @strict` | Requires concrete type annotations; lowers scalar functions to unboxed C `raw_*` |
| `# @freestanding` | Bare-metal/zero-GC mode: forbids `list`, `dict`, `set`, `str` heap allocation |

CLI gates: `blaze fmt --check <f>` -> `blaze check <f>` -> `blaze build --target native <f>`.

---

## 2. Syntax & Type System

- **Literals:** `nil`, `true`, `false`, ints `42` / `0xBEEF`, floats `3.14`, strings `"hi"` and `f"v={x}"`, bytes `b"raw"`.
- **Primitives:** `i8`, `i16`, `i32`, `i64` (`int`), `u8`, `u16`, `u32`, `u64`, `usize`, `isize`, `f32`, `f64` (`float`), `bool`, `str`, `bytes`, `nil`.
- **Containers:** `[T]` dynamic list, `{K: V}` dict, `[T; N]` fixed stack array, `[]T` typed slice (`# @strict`/`# @freestanding`).
- **Bindings & Functions:**
  - `count: i64 = 0`, `const MAGIC: u16 = 0xBEEF`, `global state` (inside `def` when mutating a module global).
  - `def add(a: i64, b: i64) -> i64 { return a + b }`
  - `def cast_u8(x: u32) -> u8 { return (x & 0xFF) as u8 }`
- **Classes, Structs & Enums:**
  - `class Box { def init(self, v) { self.v = v } }` (constructor is `init`, NEVER `__init__`).
  - `@packed struct Frame { magic: u16; val: u32 }` (newline-separated fields in Blaze).
  - `enum Cmd { Ping, SetRate }` + `match c { case Cmd.Ping: ... case _: ... }` (VM/freestanding; use `if`/`elif` in `--target native`).
- **Low-Level (`# @freestanding`):**
  - Text is bytes: `b"hi"` is a `[]u8`. Zeroed buffer: `static mut buf: [u8; 512] = [0; 512]`.
  - `p[0:n]` slices a pointer (in `unsafe`), `&mut buf` is a `*mut u8`, `&handler as usize` is a function's address.
  - Ports: `inb/outb`, `inw/outw`, `inl/outl`. `@naked` functions hold only `asm(...)`.
  - `x = 1` writes the global `x`; `x: i32 = 1` makes a local.
  - Pointers `*T` / `*mut T`, `unsafe { volatile_write(addr, val) }`, `@interrupt`, `@wasm_export`.

---

## 3. Control Flow, Errors, Async & FFI

- **Control Flow:** `if cond { ... } elif cond { ... } else { ... }`, `while cond { ... }`, `for i in range(0, n, 1) { ... }`, `for x in xs { ... }`, `break`, `continue`.
- **Boolean Ops:** `and`, `or`, `not` (NEVER `&&`, `||`, `!`).
- **Errors:** `try { ... } catch e { msg = str(e) } finally { ... }`, `throw "msg"`. *(Use `str(e)`, not `e.message`, when catching thrown strings cleanly across VM & Native.)*
- **Async (`import aio`):**
  - `async def worker(ch: int) -> nil { await aio.sleep(0.01); v = await aio.chan_recv(ch) }`
  - `aio.channel()`, `await aio.chan_send(ch, val)` / `await ch.send(val)`, `await aio.chan_recv(ch)` / `await ch.recv()`, `aio.spawn(fn())`, `aio.run(main())`, `aio.tcp_listen(port, host)`, `await aio.tcp_accept(lst)`, `await aio.tcp_read(sock, n)`, `await aio.tcp_write(sock, data)`, `aio.tcp_close(sock)`.
- **Native AOT C FFI (`--target native`):**
  ```blaze
  link("z")
  c_import("zlib.h")
  extern def crc32(crc: u64, buf: bytes, length: u32) -> u64
  ```
  *(VM runtime FFI: `import ffi`, `lib = ffi.open("libc.so.6")`, `ffi.call(lib, "abs", ["int"], "int", -5)`.)*
- **Native AOT Hosted Builtins & Methods:**
  - Builtins: `print`, `len`, `range`, `str`, `int`, `float`, `bool`, `abs`.
  - Stdlib & Package Resolution: `import <name>` searches (1) importing file's dir, (2) nearest `blaze.toml` `.blaze/packages/<name>/`, (3) `BLAZE_PATH`, (4) `~/.blaze/packages/<name>/`, (5) `~/.blaze/stdlib/` & embedded stdlib. Built-in `--target native` runtime modules: `json`, `sqlite`, `aio`, `sys`.
  - Toolchain & Packages CLI: `blaze init [name]`, `blaze install <spec|path|github:owner/repo> [--global]`, `blaze remove <name>`, `blaze list`, `blaze upgrade [--check]`.
  - `str` methods: `upper`, `lower`, `find`, `startswith`, `endswith`, `strip`, `lstrip`, `rstrip`, `split`, `replace`, `join`, `encode`.
  - `list` methods: `append`, `pop`, `clear`, `extend`. `dict` methods: `get`, `keys`, `values`, `items`, `pop`. `bytes`: `decode`.

---

## 4. Pythonisms to Avoid

1. **No colons + indentation:** Always write `{ ... }` (`if ok { ... }`). Never write `pass` (use empty `{}`).
2. **No `else if`:** Always write `elif`. Use `nil`, `true`, `false` instead of `None`, `True`, `False`.
3. **No `__init__` or `raise`/`except`:** Use `init`, `throw`, `catch`.
4. **No unsupported builtins in `--target native`:** `min`, `max`, `sum`, `sorted`, `enumerate`, `zip`, `ord`, `chr`, `all`, `any`, `isinstance` are NOT in Native AOT C codegen; write explicit loops and range checks (`"0" <= ch and ch <= "9"`).
5. **No missing string methods in Native AOT:** Avoid `.isdigit()`, `.isalpha()`, `.format()`, `.zfill()`; use slicing `s[i:i+1]`, `f"{x}"`, and helper loops.
6. **Avoid `match` in Hosted `--target native`:** Use `if`/`elif`/`else` chains (`match` is VM/freestanding only).
7. **Always declare `global x`** inside functions that assign to a top-level variable.
8. **No `> i64` literals in `--target native`:** Literals `> 0x7FFFFFFFFFFFFFFF` become `BigInt`; build `u64` constants `>= 2^63` with shifts (e.g. `(0x80 << 56)`).

---

## 5. Gold-Standard Examples

### Example 1: Hosted Script (`blaze run` & `--target native`)
```blaze
import json

def summarize(raw: str) -> str {
    rows = json.loads(raw)
    total = 0
    for row in rows {
        val = row.get("v", 0)
        if val > 0 {
            total += val
        }
    }
    return json.dumps({"count": len(rows), "total": total})
}

print(summarize("[{\"v\": 10}, {\"v\": -2}, {\"v\": 5}]"))
```

### Example 2: `# @strict` Unboxed Numeric Slice Kernel (`--target native`)
```blaze
# @strict
def dot_i64(a: []i64, b: []i64, n: i64) -> i64 {
    acc: i64 = 0
    i: i64 = 0
    while i < n {
        acc = acc + a[i] * b[i]
        i = i + 1
    }
    return acc
}
```

### Example 3: Async Channel Worker (`--target native` & `blaze run`)
```blaze
import aio

async def producer(ch: int) -> nil {
    for i in range(1, 4) {
        await aio.chan_send(ch, i * 10)
    }
    await aio.chan_send(ch, -1)
}

async def consumer(ch: int) -> int {
    sum = 0
    try {
        while true {
            msg = await aio.chan_recv(ch)
            if msg == -1 {
                break
            }
            sum += msg
        }
    } finally {
        print("sum=" + str(sum))
    }
    return sum
}

async def main() -> nil {
    ch = aio.channel()
    t1 = aio.spawn(producer(ch))
    t2 = aio.spawn(consumer(ch))
    await t1
    await t2
}

aio.run(main())
```

### Example 4: Zero-Overhead Native C FFI Wrapper (`--target native`)
```blaze
link("m")
c_import("math.h")
extern def hypot(x: f64, y: f64) -> f64

def vec_len(dx: f64, dy: f64) -> f64 {
    return hypot(dx, dy)
}

print(vec_len(3.0, 4.0))
```
