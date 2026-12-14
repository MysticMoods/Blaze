# 001: Complete Phase 2, Phase 3, and Raspberry Pi Pico Support

**Goal:** Finish the remaining Phase 2 bare-metal/freestanding gaps, implement all Phase 3 hosted/interop/security milestones from [ROADMAP.md](file:///mnt/Projects/Blaze/john/blaze/ROADMAP.md), and add Raspberry Pi Pico (`rp2040` / `rp2350`) build + template support.

**Done when:**
- [x] `&x`, `expr as Type`, module-level `static`/`const`, and multi-file `import` typecheck and lower to clean freestanding C11 (`gcc -std=c11 -ffreestanding -Wall -Wextra -Werror`).
- [x] `c_import("...")` / `extern def` lets Blaze call C header functions (e.g. `pico/stdlib.h`, `stdio.h`) without `NameError` or undefined-name warnings in `--strict` / `--freestanding`.
- [x] `blaze new <name> --template pico` and `blaze build --target rp2040` (and `rp2350`) emit valid Pico C11 + CMake/toolchain invocations for `arm-none-eabi-gcc` + `.uf2` generation, verified with freestanding C compilation tests.
- [x] Hosted C backend (`blaze build --target native`) supports ARC-managed `str`, `list`, `dict`, `class`/`struct`, `//`, `**`, `+=`, f-strings, and `2`-arg `range`, matching VM outputs in `tests/c_backend.rs`.
- [x] `aio` supports non-blocking TCP connect/accept/read/read_all/write in the VM `Scheduler` backed by a native `libc::poll` event loop shim on Unix and passes an async HTTP/JSON + SQLite verification test (`tests/test_aio_http_sqlite.bl`, `tests/aio_tcp.rs`).
- [x] `blaze run` enforces `blaze.json` `capabilities` via `Sandbox` (and `bpm.rs` verifies SHA-256 checksums in `blaze.lock`), passing `tests/sandbox.rs`, `tests/cli.rs`, `cargo clippy --tests -- -D warnings`, and `cargo test`.

## Approach
Keep the "One Frontend, Two Execution Tiers" design: complete the freestanding C11 lowering (`&x`, `as` casts, `static`/`const`, multi-file imports, and Pico `rp2040`/`rp2350` targets) before adding `extern def` / C header interop, expanding the hosted ARC `C_RUNTIME` in [codegen.rs](file:///mnt/Projects/Blaze/john/blaze/src/codegen.rs), wiring non-blocking sockets into [aio.rs](file:///mnt/Projects/Blaze/john/blaze/src/aio.rs), and enforcing `blaze.json` capabilities in [bpm.rs](file:///mnt/Projects/Blaze/john/blaze/src/bpm.rs) and [main.rs](file:///mnt/Projects/Blaze/john/blaze/src/main.rs). (`crypto` SHA-256, HMAC, and `constant_time_equals` already exist in [stdlib.rs](file:///mnt/Projects/Blaze/john/blaze/src/stdlib.rs#L2914-L3042).)

## Steps
- [x] 1. **Address-of (`&x`), pointer/int casts (`as`), and `static`/`const` globals** (files: `src/ast.rs`, `src/parser.rs`, `src/typechecker.rs`, `src/codegen.rs`) → verify: `cargo test --lib typechecker --lib codegen`
- [x] 2. **Freestanding multi-file `import` lowering** (files: `src/codegen.rs`, `src/targets.rs`, `tests/c_backend.rs`) → verify: multi-file freestanding program compiles with `gcc -std=c11 -ffreestanding -Werror`
- [x] 3. **C-header interop (`extern def` + `c_import` header prototype scanner)** (files: `src/ast.rs`, `src/parser.rs`, `src/names.rs`, `src/typechecker.rs`, `src/codegen.rs`) → verify: `c_import` + `extern def` passes `blaze check --freestanding` and links with host `gcc`
- [x] 4. **Raspberry Pi Pico (`rp2040` / `rp2350`) target, `--template pico`, and `pico_blink.bl`** (files: `src/targets.rs`, `src/main.rs`, `examples/freestanding/pico_blink.bl`, `tests/c_backend.rs`) → verify: `cargo test --lib targets --test c_backend`
- [x] 5. **Hosted ARC runtime expansion (`dict`, `str`, `class`/`struct`, `//`, `**`, `+=`, f-strings, 2-arg `range`)** (files: `src/codegen.rs`, `tests/c_backend.rs`) → verify: `cargo test --test c_backend` matches VM on hosted programs
- [x] 6. **Non-blocking TCP I/O in `aio` + native `poll` event loop shim + Verification Gate 3 test** (files: `src/aio.rs`, `src/sandbox.rs`, `tests/test_aio_http_sqlite.bl`, `tests/aio_tcp.rs`) → verify: async HTTP/JSON + SQLite test passes
- [x] 7. **`blaze.json` capability enforcement in `blaze run` & `bpm.rs` lockfile checksums** (files: `src/bpm.rs`, `src/vm.rs`, `src/main.rs`, `tests/cli.rs`) → verify: `cargo clippy --tests -- -D warnings && cargo test && ./target/debug/blaze test`

## Risks / open questions
- **Pico toolchain on this machine:** `arm-none-eabi-gcc`, `picotool`, and `PICO_SDK_PATH` are not currently installed here, so the Pico target will be verified up to freestanding C11 + CLI/CMake generation unless you install `gcc-arm-none-eabi` and the Pico SDK (or run it on your Pico machine).
- **Hosted ARC cycles:** Reference counting (`blaze_retain`/`blaze_release`) in C leaks cyclic object graphs unless weak refs or acyclic conventions are used (standard for ARC).

## Out of scope
- Phase 4 (`wasm32` DOM/Fetch/WebGPU UI framework) and Phase 5 (LSP incremental caching / expression spans / DAP debugger).
- Replacing `ffi.rs` dynamic `transmute` with `libffi` (separate VM audit fix).
