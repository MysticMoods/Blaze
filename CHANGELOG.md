# Changelog

All notable changes to Blaze are documented in this file.

## [Unreleased]

Found while building BlazeOS; tests are in `tests/kernel_gaps.rs`.

### Fixed: silently wrong results in compiled programs
- `name: type = ...` in a function always makes a local. It used to overwrite a global of the same name. Using the name above that line is now an error in kernel code.
- An imported module can write its own globals, and `module.name = value` works.
- `//` rounds down and `%` takes the divisor's sign in kernel and `@strict` native code, as in the VM. **Check code that relied on C rounding of negative numbers.**
- `/` between two whole numbers gives a fraction in kernel and `@strict` native code, as in the VM.

### Added for kernels
- `b"..."` as a `[]u8`, `[value; count]` lists (also in the VM), arrays of structs as globals.
- `p[a:b]` makes a slice from a pointer; `&array` and `&function` give usable addresses; slice bounds take any whole-number type.
- `@naked` functions, `inw`/`outw`/`inl`/`outl`, and `global name` in functions.
- `--target x86_64-kernel` optimises with `-O2`. Kernels that use no fractions get no floating-point instructions.
- Using a reserved word as a name says so.

## [1.5.0] - 2026-12-15

### Added
- **Core 10 Standard Library (`stdlib/`):** Implemented and ASan/LSan-verified 12 stdlib modules (`cli`, `path`, `fs`, `datetime`, `csv`, `toml`, `log`, `hash`, `uuid`, `math`, `testing`, plus `--target native` C FFI modules `regex` and `http_client`) with locked suites in `tests/stdlib_core10/`.
- **3-Target Hardware & System Control Deck (`apps/control_deck/`):** Shared `@packed` CRC16 binary protocol (`protocol.bl`) running simultaneously on RP2040 (`pico_node.bl` -> `.uf2`), Native AOT Linux daemon (`hub_daemon.bl` reading `/proc/loadavg` and `/proc/meminfo`, `--simulate-pico`, SQLite, SSE, webhook alerts), and WASM32 web oscilloscope (`dashboard.bl` + `index.html`), verified end-to-end by `apps/control_deck/test_e2e.py`.
- **The Blaze Book (`docs/book/`):** Complete 18-chapter textbook + 2 appendices with 9 SVG architectural diagrams, verified Blaze fences (`tools/verify_book_examples.py`), and print edition (`docs/book/Blaze-v1.5.0-Textbook.pdf`).
- **QLoRA Tooling & LLM Reference:** Added `docs/BLAZE_CHEATSHEET.md` and `tools/qlora_pipeline/` (4-gate Format/Check/VM/ASan synthesizer, repair-pair collector, QLoRA training/GGUF export).
- **Benchmark Suite (`bench/v150_suite.py`) & CI:** Reproducible multi-language benchmark harness (`fib(35)`, Sieve 1M, 10k CSV + SHA-256, `aio` async HTTP throughput) and updated GitHub Actions CI.

### Performance & Compiler Fixes
- **Unboxed `@strict` Callable Marshaling:** Added `[T; N]` array and zero-copy `bytes` -> `[]u8` slice marshaling for dynamic calls into `@strict` functions (`src/codegen.rs`), accelerating pure-Blaze 10k CSV + SHA-256 from `874.30 ms` to `219.60 ms` via `@strict` SHA-256 kernels in `stdlib/hash.bl` and substring slicing in `stdlib/csv.bl`.
- **Declarative `@strict` Handling:** Treated `@strict` as a compile-time directive in `src/parser.rs`, `src/compiler.rs`, and `src/names.rs` without generating runtime wrapper calls.
- **Zero-Leak Exception Unwinding & Native CLI Parity:** Replaced `setjmp` per-function cleanup wrappers with pointer-based `BlazeExcFrame` unwinding (`src/c_shims.rs`, `src/codegen.rs`), populated `sys.argv`/`sys.platform` in Native AOT `main()`, preserved `sys` properties across `import sys`, and added `/proc` stream reading fallback to `stdlib/fs.bl`.

## [1.4.0] - 2026-12-14

### Added
- **Unified Codegen Inspector (`blaze inspect`):** Built-in inspector (`src/inspect.rs`, `src/inspect_wasm.rs`) emitting VM bytecode, transpiled C11/C23, WASM32 WAT disassembly, and RP2040 UF2/ARMv6-M Thumb-1 disassembly without external tools.
- **Target-Aware LSP & `vscode-blaze` Extension:** Added dynamic `blaze/setTarget` target switching (`vm`, `native`, `wasm32`, `rp2040`), one-click Run/Dev/Flash Pico actions, Webview Codegen Inspector, Live Preview, and Serial Monitor (`stty` + Node streams).

## [1.3.0] - 2026-12-14

### Added & Improved
- **Native AOT `-O2` Defaults & ARC Leak Elimination:** Enabled `-O2` by default for `--target native`, released discarded expressions and hoisted temporaries cleanly, and verified zero leaks under AddressSanitizer/LeakSanitizer.
- **Unboxed `# @strict` & Zero-Alloc `range()`:** Lowered concrete `# @strict` scalars, typed slices/arrays, and `range()` loops directly to C primitive operations (`fib(35)` in `~12 ms`, Sieve 1M in `<5 ms`).
- **WASM32 Auto-Growing Heap & Thin LTO:** Added automatic `memory.grow` inside `wasm.rs` `blaze_alloc` and `lto = "thin"` / `codegen-units = 1` in release builds.

## [1.2.0] - 2026-12-13

### Added
- **Multi-Target Backends:** Native RP2040 ARMv6-M Thumb-1 emitter + UF2 packager (`--target rp2040`), standalone pure-Rust WASM32 compiler + JS glue (`--target wasm32`), Native AOT `aio` event loop (`poll(2)` coroutines, async TCP, channels), SQLite, JSON, and zero-libffi `c_import` / `extern def` C interop.

## [1.1.0] - 2026-12-13

### Added
- **Runtime & Network Foundations (Phases 1–3):** Unified typed exception hierarchy, native `struct` packing module, binary socket primitives, built-in keyword argument support, and dispatch unification (`RFC-003`).

## [1.0.0] - 2026-10-16

### Added
- **Bytecode VM & Core Language:** Fast stack-based bytecode VM (`blaze run`), inline attribute/call caches, lexer/parser/typechecker, formatter (`blaze fmt`), REPL, LSP (`blaze lsp`), capability sandbox, C embedding API (`capi/`), and initial standard library (`src/stdlib.rs`, `src/bl/`).
