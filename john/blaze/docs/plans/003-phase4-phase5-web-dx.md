# Plan 003: Phase 4 (Full-Stack Web) & Phase 5 (Developer Experience)

**Goal:** Complete Phases 4 and 5 of `ROADMAP.md` so Blaze supports native `wasm32` compilation with typed browser bindings, shared full-stack validation + `blaze dev`, human-first compiler diagnostics, upgraded LSP/VS Code hover & freestanding support, and a unified CLI.

## Approach & Key Decisions

1. **Pure-Rust WASM Emitter + `clang` Dual Path (`src/wasm.rs`, `src/targets.rs`):**
   - `clang` is not installed on this Linux host. Following the `src/rp2040.rs` pattern, add `src/wasm.rs` to compile freestanding/annotated Blaze modules (`i32`/`i64`/`f32`/`f64`/`bool`, `let`/`var`, `if`/`else`, `while`, `for .. in range(..)`, calls, `@wasm_export`, `@wasm_import`, linear memory) directly into valid WebAssembly 1.0 `.wasm` binaries (Magic `\0asm\x01\0\0\0`, Type/Import/Function/Memory/Export/Code sections).
   - If `clang` IS available on PATH and handles complex C-only idioms, keep `clang --target=wasm32` as an opt-in/fallback; otherwise emit via `src/wasm.rs` directly so `blaze build --target wasm32` works out of the box everywhere.
   - Alongside `out.wasm`, emit thin JS loader/glue (`out.wasm.js` / optional `--html` page) wiring browser imports (`dom`, `events`, `fetch`, `canvas`, `console`).
2. **Typed Browser Bindings & Shared Full-Stack Validation:**
   - Add a `web` stdlib/WASM interface (`web.dom`, `web.event`, `web.fetch`, `web.ws`, `web.canvas`, `web.log`) backed by WASM host imports in JS glue and testable stubs in `node` / VM tests.
   - Support shared Blaze data structs/validators (`struct` + pure validation functions) importable by both Blaze HTTP servers (`blaze run`) and WASM frontends (`blaze build --target wasm32`).
   - Add `blaze dev` (file watcher rebuilding `.wasm` + restarting/serving Blaze full-stack app + reload endpoint).
3. **Human-First Diagnostics (`src/diagnostics.rs`, `src/lib.rs`, `src/main.rs`):**
   - Unified colored diagnostic renderer (respecting `NO_COLOR` and non-TTY detection) showing error code/title, `file:line:col`, line numbers, source snippet, `^^^` underline carets, and actionable hints / "did you mean ...?" suggestions for parse, lexer, typecheck, unsupported-target, and runtime/VM errors.
4. **LSP & VS Code Extension Upgrades (`src/lang.rs`, `lsp/server.bl`, `vscode-blaze/`):**
   - Add `lang.hover(source, line, col, path)` + `textDocument/hover` in `lsp/server.bl` (`hoverProvider: true` in `initialize`) + `registerHoverProvider` in `vscode-blaze/extension.js` (update `vscode-blaze/test/client.test.js` accordingly).
   - Enhance `lang.check` so `@freestanding` / `@strict` annotations in a file trigger `CheckMode::Freestanding` / `CheckMode::Strict` diagnostics live in the editor (`struct`/`enum`/`unsafe`/borrow checks).
   - Add auto-import module completions & signature/doc hover for functions, structs, enums, and imports.
5. **Unified CLI Polish (`src/main.rs`):**
   - Add `blaze dev` and `blaze pkg <install|init|verify>` subcommands (keeping `blaze install` working), ensure `blaze fmt`, `blaze test`, `blaze check`, `blaze build --target ...`, `blaze new` are consistent and documented in `print_usage()`.

## Concrete Changes & Files

| Step | Scope | Primary Files |
|---|---|---|
| 1 | Phase 4A: Native `wasm32` binary emitter + JS glue | `src/wasm.rs` (new), `src/lib.rs`, `src/targets.rs` |
| 2 | Phase 4B: `web` browser bindings + `blaze dev` + Verification Gate 4 | `src/stdlib.rs`, `src/typechecker.rs`, `src/main.rs`, `examples/web/` (new), `tests/wasm_web.rs` (new) |
| 3 | Phase 5A: Human-first diagnostics module & CLI/lib integration | `src/diagnostics.rs` (new), `src/lib.rs`, `src/main.rs`, `tests/cli.rs` |
| 4 | Phase 5B: LSP hover, freestanding diagnostics, auto-import, VS Code wiring | `src/lang.rs`, `lsp/server.bl`, `vscode-blaze/extension.js`, `vscode-blaze/convert.js`, `vscode-blaze/test/client.test.js`, `tests/lsp.rs` |
| 5 | Phase 5C: Unified CLI (`blaze pkg`, `blaze dev`), docs & full verification | `src/main.rs`, `ROADMAP.md`, `tests/cli.rs` |

## Verification Plan

- Unit tests in `src/wasm.rs` and `src/diagnostics.rs`.
- `tests/wasm_web.rs`: compiles Blaze WASM frontend + executes exported & imported DOM/Canvas/Fetch/Shared-validator functions directly under `node` (`WebAssembly.instantiate`) and verifies full-stack HTTP backend + WASM client Gate 4 round-trip.
- `tests/lsp.rs` & `tests/vscode_client.rs`: verify `textDocument/hover`, `@freestanding` inline diagnostics, auto-import completions, and VS Code client tests under `node --test`.
- Full suite: `cargo clippy --tests -- -D warnings`, `cargo test`, `./target/debug/blaze test`.
