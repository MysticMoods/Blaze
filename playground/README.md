# The Blaze playground

The real interpreter (the VM, not the wasm32 compiler) built as WebAssembly, so a
web page can run any Blaze program with no server.

```sh
rustup target add wasm32-unknown-unknown   # once
playground/build.sh                        # -> target/wasm32-unknown-unknown/release/blaze_playground.wasm
node playground/web/run-node.mjs target/wasm32-unknown-unknown/release/blaze_playground.wasm hello.bl
```

`run-node.mjs` loads the module exactly as a page does, and takes an optional
file of lines for `input()`.

## The interface

Exports: `blaze_alloc(len) -> ptr`, `blaze_free(ptr, len)`, and
`blaze_run(src, src_len, stdin, stdin_len) -> status` (0 ok, 1 the script
failed, 2 not UTF-8). Imports, all under `env`:

| import | what the page does |
|---|---|
| `blaze_write(stream, ptr, len)` | show UTF-8 text; stream 1 is output, 2 errors, 3 an echoed line of input |
| `blaze_random(ptr, len)` | `crypto.getRandomValues` |
| `blaze_now() -> f64` | `performance.now() / 1000` |
| `blaze_epoch() -> f64` | `Date.now() / 1000` |
| `blaze_sleep(seconds)` | block: `Atomics.wait`, or a busy wait |

Use a fresh instance per run (compile the module once).

## What works (measured 2026-12-31)

- 535 of the 546 conformance and golden cases print exactly their `.out`.
  The 11 that differ all use files, threads, `sqlite`, or a module from
  disk, which the sandbox refuses on purpose.
- `time`, `time.sleep`, and `aio` work, on the page's clock (`blaze::clock`).
- `input()` reads the lines the page passes in; past the last it is `EOFError`.
- 4.0 MB, about 1.06 MB gzipped.
- An endless loop stops with `TimeoutError` after 200M steps (about 2 s);
  runaway recursion is a `RecursionError`.

## Limits

1. **Nesting past ~100 levels** (`((((...))))`, or printing a list nested
   thousands deep) runs out of the browser's own stack: WebAssembly cannot
   switch stacks the way chumsky's `spill-stack` does natively. It is a clean
   `RangeError` in JavaScript, not memory damage; the page reports it.
2. `ffi` is compiled out, and files, network, processes and threads are
   refused by the sandbox.
