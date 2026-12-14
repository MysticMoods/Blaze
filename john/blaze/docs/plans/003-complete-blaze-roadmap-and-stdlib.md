# 003: Complete Blaze — Stdlib & AOT Parity, Phase 4 (`wasm32` Web), Phase 5 (DX), and Safety Polish

**Goal:** Close all remaining gaps across [ROADMAP.md](file:///mnt/Projects/Blaze/john/blaze/ROADMAP.md) (Phases 4 & 5), [BLAZE_RESOURCE_SAFETY_REPORT.md](file:///mnt/Projects/Blaze/john/blaze/BLAZE_RESOURCE_SAFETY_REPORT.md), and the real-world stdlib/AOT blockers uncovered by `billing_blaze`, keeping `cargo test`, `cargo clippy --tests -- -D warnings`, `blaze test`, and `billing_blaze` tests 100% green.

**Done when:**
- [ ] **Milestone A (Stdlib & Language Parity):** `sqlite` supports parameterized queries, `close()`, `changes()`, and blobs; `net.http` supports binary bytes; `fs.stat`, `time.local`/`strftime`, `zlib`/`zip`, `__file__`, and `import ... as ...` work in VM; `billing_blaze` uses them cleanly with all 22 tests passing.
- [ ] **Milestone B (Hosted Native AOT Parity):** `blaze build --target native` supports multi-file `.bl` imports, `global`, default arguments, `type()`, and hosted C shims (`fs`, `sys`, `time`, `crypto`), compiling `billing_blaze/server.bl` natively.
- [ ] **Milestone C (Phase 4 — Web & `wasm32`):** `blaze build --target wasm32` + typed browser DOM/Event/Fetch/Canvas bindings + `blaze dev` live server work end-to-end (Verification Gate 4 interactive web app passes).
- [ ] **Milestone D (Phase 5 — DX & Safety Polish):** Expression-level diagnostics & "did you mean" hints, LSP strict/freestanding & hover/definition alignment, `blaze pkg` unified CLI, resource-safety follow-ups (`append`/GC mark/parser depth), and clean `cargo test` + `cargo clippy --tests -- -D warnings` + `blaze test`.

## Approach
Work milestone-by-milestone from the core outward so existing VM, FFI, and native AOT tests stay green at every checkpoint:
1. Fix stdlib/language ergonomics in the VM first (`sqlite`, `net`, `fs`, `time`, `zlib`/`zip`, `__file__`, `import as`) and verify with `billing_blaze`.
2. Extend `codegen.rs` + `c_shims.rs` + `targets.rs` so Hosted AOT covers multi-file imports, `global`, default params, and `fs`/`sys`/`time`/`crypto`.
3. Build Phase 4 (`wasm32` JS host bindings + `blaze dev` + interactive web demo).
4. Build Phase 5 (DX diagnostics, LSP polish, `blaze pkg` CLI) and close the remaining resource-safety & clippy items.

## Steps
- [ ] 1. **Milestone A1 — `sqlite` & `net` & `fs` & `time` upgrades** (files: `src/stdlib.rs`, `src/vm.rs`, `tests/`) → verify: `cargo test` + new stdlib tests pass
- [ ] 2. **Milestone A2 — `zlib`/`zip`, `__file__`, `import ... as ...`, and `billing_blaze` upgrade** (files: `Cargo.toml`, `src/stdlib.rs`, `src/ast.rs`, `src/parser.rs`, `src/compiler.rs`, `src/vm.rs`, `billing_blaze/*.bl`) → verify: `billing_blaze/tests/test_billing.bl` passes with real parameterized SQLite, `zlib` ZIP, and `time.local()`
- [ ] 3. **Milestone B — Hosted Native AOT parity** (files: `src/codegen.rs`, `src/c_shims.rs`, `src/targets.rs`, `tests/c_backend.rs`) → verify: `blaze build --target native billing_blaze/server.bl` compiles and passes HTTP/SQLite tests
- [ ] 4. **Milestone C — Phase 4 (`wasm32` DOM/Fetch/Canvas bindings + `blaze dev` + Gate 4 app)** (files: `src/targets.rs`, `src/codegen.rs`, `src/main.rs`, `src/bl/`, `examples/`) → verify: Gate 4 web app builds and passes automated verification
- [ ] 5. **Milestone D — Phase 5 (Diagnostics, LSP, `blaze pkg`) & Resource Safety / Clippy** (files: `src/parser.rs`, `src/typechecker.rs`, `src/names.rs`, `src/main.rs`, `src/bpm.rs`, `src/vm.rs`, `lsp/server.bl`) → verify: `cargo clippy --tests -- -D warnings && cargo test && ./target/debug/blaze test`

## Risks / open questions
- `clang` / `wasm-ld` are not installed on this host (needs user approval for `apt install clang lld`, or a built-in WASM emitter in Rust).
- Adding `flate2` (pure-Rust `miniz_oxide`) to `Cargo.toml` for standard DEFLATE/`zlib` compression requires user confirmation per `AGENTS.md`.
- `pywebview` / `PySide6`-style native GUI + HTML-to-PDF rendering remain outside Blaze's core compiler/VM scope unless explicitly requested as a separate GUI crate.

## Out of scope
- Writing a custom Qt/Chromium HTML-to-PDF engine or native Linux WebKitGTK GUI widget toolkit inside Blaze unless separately requested.
