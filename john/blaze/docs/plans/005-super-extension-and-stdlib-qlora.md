# Plan 005: `vscode-blaze` Super-Extension (`v1.4.0`) & Core 10 Stdlib + Blaze QLoRA (`v1.5.0`)

**Goal:** Turn `vscode-blaze` into a full multi-target Blaze IDE (`v1.4.0`), then lock down the Core 10 standard library specs/tests alongside `BLAZE_CHEATSHEET.md`, a compiler-verified synthetic dataset + repair-pair pipeline, and a fine-tuned Blaze QLoRA coder workflow (`v1.5.0`).

---

## Pre-Check Findings (Environment & Existing Code)

- **LSP & Extension (`lsp/server.bl`, `src/lang.rs`, `vscode-blaze/`):**
  - `vscode-blaze` (`v0.1.0`) uses dependency-free Node JS (`client.js`, `convert.js`, `extension.js`) speaking JSON-RPC to `blaze lsp` (`lsp/server.bl`, compiled into `blaze` via `include_str!`).
  - `src/lang.rs` currently exposes `lang.check(source)` (no target parameter yet) and `lang.completions(source, line, char, path)`. Any change to `lsp/server.bl` also requires `cargo install --path .` so the installed `blaze` binary embeds the updated LSP.
- **Local Tooling Audit:**
  - Available: `npm` / `npx` (`~/.local/bin`), `ollama` with `qwen2.5-coder:7b`, `~/.antigravity-ide/extensions/`, `~/.vscode/extensions/`.
  - Missing on `PATH`: `vsce`, `code` CLI, `picotool`, `wasm-objdump` / `wasm2wat`, Python `torch`/ML stack, and frontier LLM API keys. Local GPU is an **RTX 3050 4 GB VRAM**, which constrains local QLoRA training of 3B–7B models without 4-bit quantization/offload or cloud GPUs (e.g. Colab).

---

## Priority 1 — `vscode-blaze` Super-Extension (`v1.4.0`)

1. **Target-Aware LSP (`src/lang.rs`, `lsp/server.bl`):**
   - Extend `lang.check(source[, target])` and `lang.completions(source, line, char, path[, target])` with an optional target (`vm`, `native`, `wasm32`, `rp2040`) overriding file heuristics for diagnostics (`# @freestanding` hardware rules, WASM limits, host-only imports) and target-relevant completions.
   - Add `blaze/setTarget` notification handling in `lsp/server.bl` that stores the active target and re-publishes diagnostics for all open documents.
2. **Status Bar Target Switcher & Editor Title Actions (`vscode-blaze/package.json`, `extension.js`):**
   - Add a status-bar switcher (`VM` / `Native AOT` / `WASM32` / `RP2040`), persisting per-workspace and emitting `blaze/setTarget`.
   - Add `editor/title` commands & icons:
     - **Run (`blaze run`):** execute active file in integrated terminal.
     - **Dev (`blaze dev`):** launch live WASM + server rebuild task.
     - **Flash Pico (`--target rp2040`):** compile `.uf2`, detect mounted `RPI-RP2` drive (`/media/$USER/RPI-RP2`, `/run/media/$USER/RPI-RP2`) or `picotool`, and copy firmware.
3. **Side-by-Side Codegen Inspector (`vscode-blaze/inspector.js`):**
   - Command `Blaze: Inspect Generated Code` opens a Webview beside the editor, debounced on edit/save, displaying live `blaze compile` C11/C23 output (highlighting `raw_*` `# @strict` unboxed functions and `blaze_tmp_drain` / `blaze_release` calls) or structured WASM bytecode/section disassembly (using a zero-dep JS WASM decoder + optional `wasm-objdump` if installed) when `WASM32` is selected.
4. **Embedded Live Preview & Serial Monitor (`vscode-blaze/panel.js`):**
   - **Live Preview Webview:** embeds `blaze dev` (`http://127.0.0.1:<port>/`) inside the IDE with start/stop/reload controls.
   - **Serial Monitor Webview:** configures baud rate via `stty` and streams `/dev/ttyACM*` / `/dev/ttyUSB*` UART output from a connected Pico without native npm dependencies.
5. **Verification & `.vsix` Packaging Gate:**
   - Update Node tests (`vscode-blaze/test/`) and Rust tests (`cargo test --test lsp --test vscode_client`), rebuild + install `blaze`, package `vscode-blaze-1.4.0.vsix` via `@vscode/vsce`, and install into Antigravity IDE / VS Code.

---

## Priority 2 — Core 10 Stdlib + Blaze QLoRA (`v1.5.0`)

### Stage 2A — `BLAZE_CHEATSHEET.md` & Core 10 Contracts
- Author `docs/BLAZE_CHEATSHEET.md` (~1,500 tokens): exact v1.3.0 grammar, `@strict`/`@freestanding`, ARC/slice patterns, `async def`, C FFI syntax, and 4–5 idiomatic reference examples.
- Specify signatures and executable test suites (failing/pending test vectors first) for the Core 10:
  - **Pure Blaze:** `cli`, `path`/`fs`, `datetime`, `csv`, `toml`, `log`, `hash`/`uuid`, `math`, `testing`.
  - **C FFI Wrappers:** `http_client` (`libcurl`) and `regex` (`regex.h` / `pcre2`).

### Stage 2B — Compiler-Verified Dataset & Repair Pipeline
- Build the Python pipeline (`tools/dataset_gen.py`) using `BLAZE_CHEATSHEET.md` to generate `# @strict` Blaze modules + `(broken_code + diagnostic) -> fixed_code` repair pairs.
- Enforce the automated rejection gate: `blaze fmt --check` -> `blaze check` -> `blaze test` -> `--target native` ASan/LSan (`0` leaks).

### Stage 2C — QLoRA Training & Autonomous Overnight Loops
- Export/run QLoRA fine-tuning (3B–4B coder base, e.g., `Qwen2.5-Coder-3B`, either locally if dependencies/VRAM permit or via generated Colab/cloud training notebook/script).
- Build the automated Phase 1 (adversarial tests/fuzzing for compiler & existing stdlib) and Phase 2 (Core 10 module generation against Stage 2A test vectors, accepting only 100% passing, ASan-clean code).
