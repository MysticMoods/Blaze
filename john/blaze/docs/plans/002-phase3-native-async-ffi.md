# 002: Phase 3 Completion — Native Async/Await, Channels, FFI, and Hosted Stdlib (`json`/`sqlite`)

**Goal:** Complete every remaining item in Phase 3 of [ROADMAP.md](file:///mnt/Projects/Blaze/john/blaze/ROADMAP.md) so Blaze compiles multi-connection `async`/`await` + channels + `json` + `sqlite` servers natively with `--target native` and handles C interop cleanly in both the VM and AOT C backend.

**Done when:**
- [x] Hosted C backend ([codegen.rs](file:///mnt/Projects/Blaze/john/blaze/src/codegen.rs), [targets.rs](file:///mnt/Projects/Blaze/john/blaze/src/targets.rs)) supports string/list slicing + methods (`find`, `split`, `strip`, `lower`, `encode`/`decode`), `try`/`catch`/`throw`, `import json`, `import sqlite` (auto-linking `-lsqlite3`), and `@link("...")` / `extern def` / `c_import`.
- [x] [aio.rs](file:///mnt/Projects/Blaze/john/blaze/src/aio.rs) adds structured-concurrency channels (`aio.channel`, `send`, `recv`, `close`) in the VM scheduler, verified by unit/integration tests.
- [x] Hosted C backend lowers `async def` / `await` into heap-allocated C state machines driven by a native `poll(2)` scheduler (`aio.run`, `aio.sleep`, `aio.spawn`, `aio.gather`, `aio.tcp_*`, `aio.channel`).
- [x] [ffi.rs](file:///mnt/Projects/Blaze/john/blaze/src/ffi.rs) expands `call_ffi` beyond 4 fixed args (`bool`, `i64`/`u64`, `f64`, `bytes`/`ptr`, `void`, and byte-buffer `ffi.alloc`/`read`/`write` helpers) and tests pass in `blaze test`.
- [x] Verification Gate 3 passes: a pure Blaze multi-connection async HTTP/JSON + SQLite server compiles via `blaze build --target native` and passes concurrent integration tests in [c_backend.rs](file:///mnt/Projects/Blaze/john/blaze/tests/c_backend.rs), with `cargo clippy --tests -- -D warnings`, `cargo test`, and `./target/debug/blaze test` all green.

## Approach
Keep native `async`/`await` lowering self-contained inside [codegen.rs](file:///mnt/Projects/Blaze/john/blaze/src/codegen.rs) using explicit heap-allocated frame structs + `switch (frame->state)` coroutines (portable C11, zero assembly context-switching tricks) driven by a `poll(2)` C event loop mirroring [aio.rs](file:///mnt/Projects/Blaze/john/blaze/src/aio.rs). Build `json` (recursive-descent C parser/serializer) and `sqlite` (thin wrapper over `<sqlite3.h>` + `-lsqlite3` in [targets.rs](file:///mnt/Projects/Blaze/john/blaze/src/targets.rs)) directly into Hosted runtime emission when imported.

## Steps
- [x] 1. **Hosted string/bytes/slicing, `try`/`catch`/`throw`, and `@link` C interop** (files: `src/codegen.rs`, `src/targets.rs`, `src/typechecker.rs`) → verify: `cargo test --lib codegen --test c_backend`
- [x] 2. **Hosted `import json` and `import sqlite` runtime shims** (files: `src/codegen.rs`, `src/targets.rs`, `tests/c_backend.rs`) → verify: native compiled HTTP/JSON/SQLite helpers match VM output in `cargo test --test c_backend`
- [x] 3. **Channels (`aio.channel`, `send`, `recv`, `close`) in VM `aio.rs`** (files: `src/aio.rs`, `tests/aio_tcp.rs`) → verify: bounded/unbounded channel + `poll` concurrency tests pass
- [x] 4. **Native AOT `async def`/`await` state machines + C `poll(2)` event loop (`aio`)** (files: `src/codegen.rs`) → verify: `async`/`await`, `aio.sleep`, `aio.spawn`, `aio.gather`, channels, and `aio.tcp_*` compile and run natively
- [x] 5. **FFI expansion in `ffi.rs` & Hosted `extern def` C bridge** (files: `src/ffi.rs`, `src/stdlib.rs`, `tests/test_ffi.bl`, `tests/c_backend.rs`) → verify: `./target/debug/blaze test` and `cargo test --test c_backend` pass
- [x] 6. **Verification Gate 3 & Roadmap sign-off** (files: `examples/` or `tests/`, `tests/c_backend.rs`, `ROADMAP.md`) → verify: native AOT multi-connection async HTTP/JSON + SQLite server test, `cargo clippy --tests -- -D warnings`, `cargo test`, and `./target/debug/blaze test` all pass

## Risks / open questions
- **Awaiting inside nested loops/conditionals in C coroutines:** Splitting coroutine locals into the heap frame struct avoids stack-variable loss across `switch (state)` jumps; `try`/`catch` inside coroutines will save/restore `jmp_buf` per step.
- **`sqlite3.h` dependency on Linux hosts:** `/usr/include/sqlite3.h` and `libsqlite3.so` are installed on this machine; only native programs that `import sqlite` will `#include <sqlite3.h>` and link `-lsqlite3`, so programs not using SQLite keep zero extra dependencies.

## Out of scope
- Multi-threaded (`thread.spawn`) lock-free shared heap across OS threads in Hosted C mode (C coroutines are cooperative and single-threaded like `aio.rs`).
- Arbitrary C variadic (`printf`-style) FFI signatures in the VM interpreter (`extern def` in C compilation handles them natively via `<stdio.h>`).
