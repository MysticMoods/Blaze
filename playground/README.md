# The Blaze playground

The real interpreter (the VM, not the wasm32 compiler) built as WebAssembly, so a
web page can run any Blaze program with no server.

```sh
rustup target add wasm32-unknown-unknown   # once
playground/build.sh                        # -> target/wasm32-unknown-unknown/release/blaze_playground.wasm
node playground/web/run-node.mjs target/wasm32-unknown-unknown/release/blaze_playground.wasm hello.bl
```

`run-node.mjs` loads the module exactly as a page will: it supplies the two
imports (`env.blaze_write` for output, `env.blaze_random` for randomness), writes
the script into memory from `blaze_alloc`, and calls `blaze_run`.

## What works (measured 2026-12-31)

- 534 of the 546 conformance and golden cases print exactly their `.out`.
  The 12 that differ all use files, threads, `sqlite` or a module from disk,
  which the sandbox refuses on purpose — plus `async_await`, see below.
- 4.0 MB, 1.06 MB gzipped.
- An endless loop stops with `TimeoutError` after 200M steps (about 2 s);
  runaway recursion is a `RecursionError`.

## Known gaps

1. **No clock.** Rust's `Instant`/`SystemTime` panic on this target, so
   `time.time()`, `time.sleep`, and `aio` (`async_await.bl`) stop with
   "internal error". Needs one clock function in the core crate that asks
   the page (`performance.now()`, `Date.now()`) here.
2. **Nesting past ~100 levels** (`((((...))))`) overflows the browser's own
   stack: WebAssembly cannot switch stacks the way chumsky's `spill-stack`
   does natively (2000 levels). The page must catch the `RangeError`.
3. **`input()`** is refused (no Stdin capability). A page could supply lines.
4. `ffi` is compiled out of the browser build.
